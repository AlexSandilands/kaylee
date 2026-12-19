//! `/etc/kaylee/finance.toml`: which accounts to sync, and when the Redbark key expires. It holds no secrets.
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
        }
        Ok(settings)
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
        ];
        for (text, why) in refused {
            let said = Settings::parse(text).unwrap_err();
            assert!(said.contains(why), "{text:?}: {said}");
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
