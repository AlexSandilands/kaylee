//! `/etc/kaylee/finance.toml`: which accounts to sync, when the Redbark key expires, whom the backups are encrypted
//! to, the cards' due dates, which user the read service answers, and who may see the dashboard. It holds no secrets.
//! `finance/example.toml` is the example the package installs.
//!
//! The file belongs to root and is changed with `sudoedit`, so nothing running as the owner's user can widen what is
//! fetched. A file that someone else could have written is refused, as the approved project list is. The path is
//! fixed; no setting or environment variable moves it.

use std::{fs, net::IpAddr, os::unix::fs::MetadataExt, path::Path};

use jiff::civil::Date;
use serde::Deserialize;

use crate::error::{Failure, Result};

pub const PATH: &str = "/etc/kaylee/finance.toml";

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default)]
    pub redbark: RedbarkSettings,
    #[serde(default)]
    pub backup: BackupSettings,
    #[serde(default)]
    pub serve: ServeSettings,
    #[serde(default)]
    pub dashboard: DashboardSettings,
    /// The accounts to sync. Every other account is left out, and its balances and transactions are never fetched.
    #[serde(default, rename = "account")]
    pub accounts: Vec<AccountSetting>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RedbarkSettings {
    /// When the key expires, as Redbark showed it when the key was made. Redbark gives no way to read it back with
    /// read-only scopes, so it is written down here, and the runs warn 30 days before. `"YYYY-MM-DD"`.
    key_expires_on: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupSettings {
    /// The age public keys (`age1…`) the nightly backups are encrypted to. The private keys never come near the host.
    #[serde(default)]
    pub recipients: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServeSettings {
    /// The only user whose programs may ask the read service questions over its socket: the owner, who runs Kaylee's
    /// MCP server. `id -u` shows it. Without it the service does not start.
    pub owner_uid: Option<u32>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DashboardSettings {
    /// The host's name on the tailnet, as Tailscale serves the dashboard: `host.tailnet-name.ts.net`.
    pub host: Option<String>,
    /// The owner's Tailscale login, which Tailscale sends with each request from the owner's devices. Only that login
    /// sees the dashboard.
    pub login: Option<String>,
    /// The tailnet addresses of the owner's devices that may open it, such as a phone and a laptop. Tailscale's login
    /// is per device, not per person: anything on any device signed in as the owner comes with the owner's login,
    /// this host included, where tailscaled serves the port to every user. So every other address is refused.
    #[serde(default)]
    pub devices: Vec<IpAddr>,
}

/// Who may see the dashboard, once all of `[dashboard]` is set.
pub struct Allowed<'a> {
    pub host: &'a str,
    pub login: &'a str,
    pub devices: &'a [IpAddr],
}

impl DashboardSettings {
    /// All three, or the dashboard is off.
    pub fn allowed(&self) -> Option<Allowed<'_>> {
        if self.devices.is_empty() {
            return None;
        }
        Some(Allowed { host: self.host.as_deref()?, login: self.login.as_deref()?, devices: &self.devices })
    }
}

/// A name that Tailscale gives a machine: `host.tailnet-name.ts.net`, in lowercase.
pub fn is_tailnet_name(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    host.len() <= 253
        && host.ends_with(".ts.net")
        && labels.len() >= 4
        && labels.iter().all(|label| {
            (1..=63).contains(&label.len())
                && label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

/// An age X25519 public key: `age1` and 58 characters of bech32. Plugin keys are refused, as their plugins would have
/// to run in the backup unit.
pub fn is_age_recipient(text: &str) -> bool {
    const BECH32: &str = "qpzry9x8gf2tvdw0s3jn54khce6mua7l";
    text.len() == 62 && text.starts_with("age1") && text[4..].chars().all(|c| BECH32.contains(c))
}

impl RedbarkSettings {
    pub fn key_expires_on(&self) -> Option<Date> {
        self.key_expires_on.as_deref().and_then(|text| text.parse().ok())
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountSetting {
    /// The account's name or nickname in Redbark, exactly.
    pub name: String,
    /// Redbark's id (`acct_…`), needed only when two accounts have the same name.
    pub id: Option<String>,
    pub role: Role,
    /// For a card: the day of the month its payment is due, 1 to 31. A due date on a weekend or a public holiday in
    /// New Zealand moves to the next business day, and a day past the month's end to its last day.
    pub due_day: Option<i8>,
    /// For a card: the day of the month its statement closes, 1 to 31.
    pub statement_day: Option<i8>,
    /// For a card: the name of the account its payment comes from, as another `[[account]]` here names it.
    pub pays_from: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Everyday,
    Savings,
    Card,
    Brokerage,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Everyday => "everyday",
            Role::Savings => "savings",
            Role::Card => "card",
            Role::Brokerage => "brokerage",
        }
    }
}

impl Settings {
    /// Reads the file, which `owner` must own and nobody else may write: root, except in tests.
    pub fn load(path: &Path, owner: u32) -> Result<Settings> {
        let shown = path.display();
        let meta = fs::symlink_metadata(path).map_err(|_| {
            Failure::setup(format!("{shown} is missing. Copy /usr/share/kaylee/finance.toml there with sudo"))
        })?;
        if !meta.is_file() || meta.uid() != owner || meta.mode() & 0o022 != 0 {
            return Err(Failure::setup(format!(
                "{shown} must be a plain file of root that only root can write, so it is not used"
            )));
        }
        let text = fs::read_to_string(path).map_err(|_| Failure::setup(format!("{shown} cannot be read")))?;
        Settings::parse(&text).map_err(|why| Failure::setup(format!("{shown}: {why}")))
    }

    pub fn parse(text: &str) -> Result<Settings, String> {
        let settings: Settings = toml::from_str(text).map_err(|why| why.message().to_owned())?;
        if settings.redbark.key_expires_on.is_some() && settings.redbark.key_expires_on().is_none() {
            return Err("key_expires_on is not a date like \"2027-12-19\"".into());
        }
        if let Some(number) = settings.backup.recipients.iter().position(|key| !is_age_recipient(key)) {
            return Err(format!("recipient number {} is not an age public key (age1…, 62 characters)", number + 1));
        }
        if settings.accounts.is_empty() {
            return Err("it names no [[account]], so there is nothing to sync".into());
        }
        for (number, account) in settings.accounts.iter().enumerate() {
            if account.name.trim().is_empty() {
                return Err(format!("[[account]] number {} has no name", number + 1));
            }
            if account.id.as_deref().is_some_and(|id| !crate::redbark::is_account_id(id)) {
                return Err(format!("[[account]] number {} has an id that is not acct_ and letters", number + 1));
            }
            let card_only = account.due_day.is_some() || account.statement_day.is_some() || account.pays_from.is_some();
            if card_only && account.role != Role::Card {
                return Err(format!(
                    "[[account]] number {} has due_day, statement_day or pays_from, which only a card has",
                    number + 1
                ));
            }
            if [account.due_day, account.statement_day].into_iter().flatten().any(|day| !(1..=31).contains(&day)) {
                return Err(format!("[[account]] number {}: a day of the month is 1 to 31", number + 1));
            }
            if let Some(from) = &account.pays_from {
                let payer = settings.accounts.iter().find(|other| other.name == *from);
                if !payer.is_some_and(|payer| payer.role == Role::Everyday || payer.role == Role::Savings) {
                    return Err(format!(
                        "[[account]] number {}: pays_from must be the name of an everyday or savings [[account]] here",
                        number + 1
                    ));
                }
            }
        }
        if settings.serve.owner_uid == Some(0) {
            return Err("owner_uid may not be 0: the read service never answers root".into());
        }
        let dashboard = &settings.dashboard;
        let set = [dashboard.host.is_some(), dashboard.login.is_some(), !dashboard.devices.is_empty()];
        if set.contains(&true) && set.contains(&false) {
            return Err("[dashboard] needs host, login and devices, or none of them".into());
        }
        if !dashboard.devices.iter().all(|address| crate::dashboard::is_tailnet_address(*address)) {
            return Err(
                "[dashboard] devices must be tailnet addresses of your devices, as `tailscale ip` gives them".into()
            );
        }
        if dashboard.host.as_deref().is_some_and(|host| !is_tailnet_name(host)) {
            return Err("[dashboard] host must be the host's name on the tailnet, like host.tailnet-name.ts.net".into());
        }
        if dashboard
            .login
            .as_deref()
            .is_some_and(|login| login.is_empty() || login.len() > 200 || !login.bytes().all(|b| b.is_ascii_graphic()))
        {
            return Err("[dashboard] login must be a Tailscale login, like you@github or you@example.com".into());
        }
        Ok(settings)
    }

    /// What `kaylee-finance settings` prints: counts and roles, never an account's name, so it is safe in a log.
    pub fn summary(&self) -> String {
        let mut roles = std::collections::BTreeMap::<&str, usize>::new();
        for account in &self.accounts {
            *roles.entry(account.role.as_str()).or_default() += 1;
        }
        let counted: Vec<String> = roles.iter().map(|(role, count)| format!("{count} {role}")).collect();
        let expiry = self.redbark.key_expires_on().map_or("not written down".into(), |date| date.to_string());
        let answers = match self.serve.owner_uid {
            Some(uid) => format!("The read service answers user {uid}."),
            None => "The read service is off: [serve] owner_uid is not set.".into(),
        };
        let dashboard = match self.dashboard.allowed() {
            Some(allowed) => {
                format!(
                    " The dashboard is on, for one Tailscale login from {} device address(es).",
                    allowed.devices.len()
                )
            }
            None => " The dashboard is off: [dashboard] is not set.".into(),
        };
        format!(
            "{} accounts to sync ({}). The Redbark key expires: {expiry}. Backups are encrypted to {} age key(s). \
             {answers}{dashboard}",
            self.accounts.len(),
            counted.join(", "),
            self.backup.recipients.len()
        )
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    const EXAMPLE: &str = r#"
[redbark]
key_expires_on = "2027-12-19"

[[account]]
name = "Joint Savings"
role = "savings"

[[account]]
name = "Visa Platinum Rewards"
id = "acct_Visa01"
role = "card"
"#;

    #[test]
    fn reads_accounts_roles_and_the_expiry() {
        let settings = Settings::parse(EXAMPLE).unwrap();
        assert_eq!(settings.accounts.len(), 2);
        assert_eq!(settings.accounts[1].role, Role::Card);
        assert_eq!(settings.redbark.key_expires_on(), Some(jiff::civil::date(2027, 12, 19)));
    }

    #[test]
    fn refuses_what_it_does_not_know() {
        let refused = [
            ("", "names no [[account]]"),
            ("[redbark]\nkey_expires_on = \"next year\"\n", "not a date"),
            ("[[account]]\nname = \"A\"\nrole = \"mortgage\"\n", "unknown variant"),
            ("[[account]]\nname = \"A\"\nrole = \"card\"\nlimit = 5\n", "unknown field"),
            ("[[account]]\nname = \" \"\nrole = \"card\"\n", "has no name"),
            ("[[account]]\nname = \"A\"\nid = \"../x\"\nrole = \"card\"\n", "not acct_"),
            ("[backup]\nrecipients = [\"age1yubikey1qwerty\"]\n", "not an age public key"),
            ("[backup]\nrecipient = \"x\"\n", "unknown field"),
            ("[serve]\nowner_uid = 0\n[[account]]\nname = \"A\"\nrole = \"card\"\n", "never answers root"),
            ("[[account]]\nname = \"A\"\nrole = \"savings\"\ndue_day = 5\n", "only a card has"),
            ("[[account]]\nname = \"A\"\nrole = \"card\"\ndue_day = 32\n", "1 to 31"),
            ("[[account]]\nname = \"A\"\nrole = \"card\"\nstatement_day = 0\n", "1 to 31"),
            ("[[account]]\nname = \"A\"\nrole = \"card\"\npays_from = \"B\"\n", "pays_from must be"),
            ("[[account]]\nname = \"A\"\nrole = \"card\"\npays_from = \"A\"\n", "pays_from must be"),
            (
                "[dashboard]\nhost = \"host.tail1.ts.net\"\n[[account]]\nname = \"A\"\nrole = \"card\"\n",
                "or none of them",
            ),
            (
                "[dashboard]\nhost = \"host.tail1.ts.net\"\nlogin = \"a@b\"\n\
                 [[account]]\nname = \"A\"\nrole = \"card\"\n",
                "or none of them",
            ),
            (
                "[dashboard]\nhost = \"host.tail1.ts.net\"\nlogin = \"a@b\"\n\
                 devices = [\"127.0.0.1\"]\n[[account]]\nname = \"A\"\nrole = \"card\"\n",
                "tailnet addresses of your devices",
            ),
            (
                "[dashboard]\nhost = \"example.com\"\nlogin = \"a@b\"\n\
                 devices = [\"100.70.0.1\"]\n[[account]]\nname = \"A\"\nrole = \"card\"\n",
                "on the tailnet",
            ),
            (
                "[dashboard]\nhost = \"Host.tail1.ts.net\"\nlogin = \"a@b\"\n\
                 devices = [\"100.70.0.1\"]\n[[account]]\nname = \"A\"\nrole = \"card\"\n",
                "on the tailnet",
            ),
            (
                "[dashboard]\nhost = \"host.tail1.ts.net\"\nlogin = \"a b\"\n\
                 devices = [\"100.70.0.1\"]\n[[account]]\nname = \"A\"\nrole = \"card\"\n",
                "a Tailscale login",
            ),
            ("[dashboard]\nport = 80\n", "unknown field"),
        ];
        for (text, why) in refused {
            let said = Settings::parse(text).unwrap_err();
            assert!(said.contains(why), "{text:?}: {said}");
        }
    }

    #[test]
    fn the_example_is_valid_and_names_the_five_accounts() {
        let settings = Settings::parse(include_str!("../example.toml")).unwrap();
        assert_eq!(settings.accounts.len(), 5);
        assert!(settings.backup.recipients.is_empty());
        assert_eq!(
            settings.summary(),
            "5 accounts to sync (1 card, 1 everyday, 3 savings). The Redbark key expires: not written down. \
             Backups are encrypted to 0 age key(s). The read service is off: [serve] owner_uid is not set. \
             The dashboard is off: [dashboard] is not set."
        );
        assert!(!settings.summary().contains("Joint"));
    }

    #[test]
    fn age_recipients() {
        let key = format!("age1{}", "q".repeat(58));
        assert!(is_age_recipient(&key));
        let settings = Settings::parse(&format!("[backup]\nrecipients = [\"{key}\"]\n{EXAMPLE}")).unwrap();
        assert_eq!(settings.backup.recipients, std::slice::from_ref(&key));
        for wrong in [&key[..61], &format!("{key}q"), &key.replace("age1q", "age1b"), &key.to_uppercase()] {
            assert!(!is_age_recipient(wrong), "{wrong}");
        }
    }

    #[test]
    fn a_file_others_could_write_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("finance.toml");
        fs::write(&path, EXAMPLE).unwrap();
        let me = fs::metadata(&path).unwrap().uid();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o664)).unwrap();
        assert!(Settings::load(&path, me).unwrap_err().to_string().contains("only root can write"));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Settings::load(&path, me + 1).is_err());
        assert!(Settings::load(&path, me).is_ok());

        let link = folder.path().join("link.toml");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(Settings::load(&link, me).is_err());
    }
}
