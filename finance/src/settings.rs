//! `/etc/kaylee/finance.toml`: which accounts to sync, when the Redbark key and the IBKR token expire, whom the
//! backups are encrypted to, the cards' due dates, which user the read service answers, and who may see the
//! dashboard. It holds no secrets. `finance/example.toml` is the example the package installs.
//!
//! The file belongs to root and is changed with `sudoedit`, so nothing running as the owner's user can widen what is
//! fetched. A file that someone else could have written is refused, as the approved project list is. The path is
//! fixed; no setting or environment variable moves it.

use std::{fs, os::unix::fs::MetadataExt, path::Path};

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
    pub ibkr: IbkrSettings,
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

/// For an account with `source = "ibkr"`, which is read straight from Interactive Brokers.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IbkrSettings {
    /// The number IBKR gives the Flex query. It is no secret: without the token it opens nothing.
    pub query_id: Option<String>,
    /// When the token expires, as IBKR showed it when the token was made. `"YYYY-MM-DD"`.
    token_expires_on: Option<String>,
}

impl IbkrSettings {
    pub fn token_expires_on(&self) -> Option<Date> {
        self.token_expires_on.as_deref().and_then(|text| text.parse().ok())
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupSettings {
    /// The age public keys (`age1…` or `age1pq1…`) the nightly backups are encrypted to. The private keys never come near the host.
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
}

impl DashboardSettings {
    /// Both, or the dashboard is off.
    pub fn allowed(&self) -> Option<(&str, &str)> {
        Some((self.host.as_deref()?, self.login.as_deref()?))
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

fn is_query_id(id: &str) -> bool {
    (1..=20).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_digit())
}

/// An age public key of one of the two kinds age makes itself: a classic X25519 one, `age1` and 58 characters of
/// bech32, or a post-quantum ML-KEM-768 + X25519 one, `age1pq1` and 1952, which `age-keygen` makes by default since
/// age 1.3. Plugin keys are refused, as their plugins would have to run in the backup unit.
pub fn is_age_recipient(text: &str) -> bool {
    const BECH32: &str = "qpzry9x8gf2tvdw0s3jn54khce6mua7l";
    let bech32 = |rest: &str| rest.chars().all(|c| BECH32.contains(c));
    match text.len() {
        62 => text.starts_with("age1") && bech32(&text[4..]),
        1959 => text.starts_with("age1pq1") && bech32(&text[7..]),
        _ => false,
    }
}

impl RedbarkSettings {
    pub fn key_expires_on(&self) -> Option<Date> {
        self.key_expires_on.as_deref().and_then(|text| text.parse().ok())
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccountSetting {
    /// The account's name or nickname in Redbark, exactly. For an IBKR account, any name.
    pub name: String,
    /// Redbark's id (`acct_…`), needed only when two accounts have the same name.
    pub id: Option<String>,
    pub role: Role,
    /// Where the account is read from. Only a brokerage account can come from IBKR.
    #[serde(default)]
    pub source: Source,
    /// For a card: the day of the month its payment is due, 1 to 31. A due date on a weekend or a public holiday in
    /// New Zealand moves to the next business day, and a day past the month's end to its last day.
    pub due_day: Option<i8>,
    /// For a card: the day of the month its statement closes, 1 to 31.
    pub statement_day: Option<i8>,
    /// For a card: the name of the account its payment comes from, as another `[[account]]` here names it.
    pub pays_from: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    #[default]
    Redbark,
    Ibkr,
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
        if settings.ibkr.token_expires_on.is_some() && settings.ibkr.token_expires_on().is_none() {
            return Err("token_expires_on is not a date like \"2027-12-19\"".into());
        }
        if settings.ibkr.query_id.as_deref().is_some_and(|id| !is_query_id(id)) {
            return Err("[ibkr] query_id is not the number of a Flex query".into());
        }
        if let Some(number) = settings.backup.recipients.iter().position(|key| !is_age_recipient(key)) {
            return Err(format!(
                "recipient number {} is not an age public key (age1… of 62 characters, or age1pq1… of 1959)",
                number + 1
            ));
        }
        // age refuses to encrypt to both kinds at once, as the file would then be no safer than its classic key. Caught
        // here, the mistake stops the setup, rather than every nightly backup.
        let post_quantum = settings.backup.recipients.iter().filter(|key| key.starts_with("age1pq1")).count();
        if post_quantum != 0 && post_quantum != settings.backup.recipients.len() {
            return Err("the recipients mix post-quantum (age1pq1…) and classic (age1…) keys, which age refuses: \
                        use one kind"
                .into());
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
            if account.source == Source::Ibkr {
                if account.role != Role::Brokerage || account.id.is_some() {
                    return Err(format!(
                        "[[account]] number {} has source = \"ibkr\", so it needs role = \"brokerage\" and no id",
                        number + 1
                    ));
                }
                if settings.ibkr.query_id.is_none() {
                    return Err("an [[account]] has source = \"ibkr\", which needs query_id in [ibkr]".into());
                }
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
        if settings.accounts.iter().filter(|account| account.source == Source::Ibkr).count() > 1 {
            return Err("only one [[account]] can have source = \"ibkr\"".into());
        }
        // The setup, the timers and the answers are all built around the bank accounts.
        if settings.accounts.iter().all(|account| account.source == Source::Ibkr) {
            return Err("no [[account]] is read from Redbark, and Kaylee Finance needs at least one that is".into());
        }
        if settings.serve.owner_uid == Some(0) {
            return Err("owner_uid may not be 0: the read service never answers root".into());
        }
        let dashboard = &settings.dashboard;
        if dashboard.host.is_some() != dashboard.login.is_some() {
            return Err("[dashboard] needs both host and login, or neither".into());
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

    /// The name of the account that is read straight from IBKR, if there is one.
    pub fn ibkr_account(&self) -> Option<&str> {
        let account = self.accounts.iter().find(|account| account.source == Source::Ibkr);
        account.map(|account| account.name.as_str())
    }

    /// Whether a brokerage account of Redbark's, with this id and any of these names, is still one to read there.
    pub fn has_redbark_brokerage(&self, id: &str, names: &[Option<&str>]) -> bool {
        self.accounts.iter().any(|account| {
            account.role == Role::Brokerage
                && account.source == Source::Redbark
                && match &account.id {
                    // Its name may have changed since the last sync.
                    Some(wanted) => wanted == id,
                    None => names.contains(&Some(account.name.as_str())),
                }
        })
    }

    /// The number of the Flex query that account is read with.
    pub fn flex_query(&self) -> Option<&str> {
        self.ibkr_account().and(self.ibkr.query_id.as_deref())
    }

    /// What `kaylee-finance settings --facts` prints for `deploy/bin/common.sh`, which never reads the file itself: TOML
    /// can write one thing in many ways. No names here either.
    pub fn facts(&self) -> String {
        let yes = |is: bool| if is { "yes" } else { "no" };
        let redbark_brokerage =
            self.accounts.iter().any(|account| account.role == Role::Brokerage && account.source == Source::Redbark);
        let mut facts =
            format!("ibkr={}\nredbark_brokerage={}\n", yes(self.ibkr_account().is_some()), yes(redbark_brokerage));
        for (name, date) in
            [("key_expires_on", self.redbark.key_expires_on()), ("token_expires_on", self.ibkr.token_expires_on())]
        {
            if let Some(date) = date {
                facts.push_str(&format!("{name}={date}\n"));
            }
        }
        facts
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
            Some(_) => " The dashboard is on, for one Tailscale login.",
            None => " The dashboard is off: [dashboard] is not set.",
        };
        let ibkr = match self.ibkr_account() {
            Some(_) => {
                let expiry = self.ibkr.token_expires_on().map_or("not written down".into(), |date| date.to_string());
                format!(" The IBKR account is read from IBKR. Its token expires: {expiry}.")
            }
            None => String::new(),
        };
        format!(
            "{} accounts to sync ({}). The Redbark key expires: {expiry}.{ibkr} Backups are encrypted to {} age \
             key(s). {answers}{dashboard}",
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

    #[test]
    fn a_redbark_brokerage_is_found_by_its_id_if_it_has_one_and_else_by_a_name() {
        let with =
            |id: &str| Settings::parse(&format!("[[account]]\nname = \"Shares\"\nrole = \"brokerage\"\n{id}")).unwrap();
        let named = with("");
        assert!(named.has_redbark_brokerage("acct_a", &[Some("Other"), Some("Shares")]));
        assert!(!named.has_redbark_brokerage("acct_a", &[Some("Other"), None]));
        // Renamed in Redbark since the last sync.
        let by_id = with("id = \"acct_a\"");
        assert!(by_id.has_redbark_brokerage("acct_a", &[Some("Other"), None]));
        assert!(!by_id.has_redbark_brokerage("acct_b", &[Some("Shares"), None]));
    }

    /// However the file is written.
    #[test]
    fn the_facts_for_the_scripts() {
        let facts = |text: &str| Settings::parse(text).unwrap().facts();
        let lines = "[[account]]\nname = \"S\"\nrole = \"savings\"\n";
        assert_eq!(facts(lines), "ibkr=no\nredbark_brokerage=no\n");
        let both = "account = [{\n name = 'I',\n role = 'brokerage', source = 'ibkr',\n}, {name='R', role='brokerage'}]\n\
                    ibkr = { query_id = '1', token_expires_on = '2099-01-01', }\nredbark.key_expires_on = '2098-01-01'\n";
        assert_eq!(
            facts(both),
            "ibkr=yes\nredbark_brokerage=yes\nkey_expires_on=2098-01-01\ntoken_expires_on=2099-01-01\n"
        );
    }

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
            ("[dashboard]\nhost = \"host.tail1.ts.net\"\n[[account]]\nname = \"A\"\nrole = \"card\"\n", "both host"),
            (
                "[dashboard]\nhost = \"example.com\"\nlogin = \"a@b\"\n[[account]]\nname = \"A\"\nrole = \"card\"\n",
                "on the tailnet",
            ),
            (
                "[dashboard]\nhost = \"Host.tail1.ts.net\"\nlogin = \"a@b\"\n[[account]]\nname = \"A\"\nrole = \"card\"\n",
                "on the tailnet",
            ),
            (
                "[dashboard]\nhost = \"host.tail1.ts.net\"\nlogin = \"a b\"\n[[account]]\nname = \"A\"\nrole = \"card\"\n",
                "a Tailscale login",
            ),
            ("[dashboard]\nport = 80\n", "unknown field"),
            ("[ibkr]\ntoken_expires_on = \"soon\"\n", "not a date"),
            ("[ibkr]\nquery_id = \"1&t=2\"\n", "not the number"),
            ("[ibkr]\ntoken = \"1\"\n", "unknown field"),
            ("[[account]]\nname = \"A\"\nrole = \"brokerage\"\nsource = \"ibkr\"\n", "needs query_id"),
            ("[[account]]\nname = \"A\"\nrole = \"savings\"\nsource = \"ibkr\"\n", "needs role"),
            (
                "[ibkr]\nquery_id = \"1\"\n[[account]]\nname = \"A\"\nrole = \"brokerage\"\nsource = \"ibkr\"\n",
                "at least one",
            ),
            (
                "[ibkr]\nquery_id = \"1\"\n[[account]]\nname = \"A\"\nrole = \"brokerage\"\nsource = \"ibkr\"\n\
                 [[account]]\nname = \"B\"\nrole = \"brokerage\"\nsource = \"ibkr\"\n",
                "only one",
            ),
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

        let post_quantum = format!("age1pq1{}", "q".repeat(1952));
        assert!(is_age_recipient(&post_quantum));
        let two =
            Settings::parse(&format!("[backup]\nrecipients = [\"{post_quantum}\", \"{post_quantum}\"]\n{EXAMPLE}"));
        assert_eq!(two.unwrap().backup.recipients.len(), 2);
        let mixed = Settings::parse(&format!("[backup]\nrecipients = [\"{key}\", \"{post_quantum}\"]\n{EXAMPLE}"));
        assert!(mixed.unwrap_err().contains("mix post-quantum"));
        let plugin = format!("age1pqx1{}", "q".repeat(1951));
        for wrong in
            [&post_quantum[..1958], &format!("{post_quantum}q"), &plugin, &post_quantum.replace("1pq1q", "1pq1b")]
        {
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
