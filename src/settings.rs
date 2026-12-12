//! The settings file: everything private about one installation.
//!
//! The tool carries no account name, host name or path of its own. One TOML
//! file declares which accounts it may touch and where their passwords are
//! kept; see `dedup.example.toml` for the shape.

#![forbid(unsafe_code)]

use serde::Deserialize;
use std::path::PathBuf;

/// The declared settings.
#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// A sops file holding `jmap_url` and one password per account under `mailboxes`.
    pub secrets_file: String,
    /// The account names (JMAP user names) the tool may act on.
    pub accounts: Vec<String>,
}

/// An account name goes into a sops key expression and a login: keep it plain.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '@' | '+' | '-'))
}

impl Settings {
    /// Parse and validate the text of a settings file.
    pub fn parse(text: &str) -> Result<Settings, String> {
        let s: Settings = toml::from_str(text).map_err(|e| format!("settings: {e}"))?;
        if s.secrets_file.trim().is_empty() {
            return Err("settings: secrets_file is empty".to_string());
        }
        if s.accounts.is_empty() {
            return Err("settings: accounts is empty".to_string());
        }
        for (i, a) in s.accounts.iter().enumerate() {
            if !plain_name(a) {
                return Err(format!(
                    "settings: account {a:?} is not a plain name (letters, digits and . _ @ + -)"
                ));
            }
            if s.accounts[..i].contains(a) {
                return Err(format!("settings: account {a:?} is listed twice"));
            }
        }
        Ok(s)
    }

    /// Read the settings file at `path`.
    pub fn load(path: &std::path::Path) -> Result<Settings, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("settings: cannot read {}: {e}", path.display()))?;
        Settings::parse(&text)
    }

    /// The secrets file with a leading `~/` expanded to `home`.
    pub fn secrets_path(&self, home: Option<&str>) -> Result<String, String> {
        match self.secrets_file.strip_prefix("~/") {
            Some(rest) => home
                .map(|h| format!("{}/{rest}", h.trim_end_matches('/')))
                .ok_or_else(|| "HOME unset".to_string()),
            None => Ok(self.secrets_file.clone()),
        }
    }
}

/// Where the settings file is: the `--settings` argument, else `DEDUP_SETTINGS`,
/// else `dedup/settings.toml` under the user's config directory.
pub fn locate(
    arg: Option<&str>,
    env_file: Option<&str>,
    xdg_config: Option<&str>,
    home: Option<&str>,
) -> Result<PathBuf, String> {
    if let Some(p) = arg.or(env_file).filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    if let Some(x) = xdg_config.filter(|x| !x.is_empty()) {
        return Ok(PathBuf::from(x).join("dedup/settings.toml"));
    }
    let h = home.ok_or_else(|| "HOME unset".to_string())?;
    Ok(PathBuf::from(h).join(".config/dedup/settings.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_example_file_parses_and_names_what_it_declares() {
        let s = Settings::parse(include_str!("../dedup.example.toml")).expect("example parses");
        assert_eq!(s.accounts, ["alice", "bob", "shared"]);
        assert_eq!(
            s.secrets_path(Some("/home/someone")).unwrap(),
            "/home/someone/secrets/mail.yml"
        );
    }

    #[test]
    fn a_bad_file_is_refused() {
        let ok = "secrets_file = \"/s.yml\"\naccounts = [\"a\"]\n";
        assert!(Settings::parse(ok).is_ok());
        // no accounts, an unknown key, a name that would break the sops expression, a repeated name
        assert!(Settings::parse("secrets_file = \"/s.yml\"\naccounts = []\n").is_err());
        assert!(
            Settings::parse("secrets_file = \"/s.yml\"\naccounts = [\"a\"]\nextra = 1\n").is_err()
        );
        assert!(Settings::parse("secrets_file = \"/s.yml\"\naccounts = [\"a\\\"]x\"]\n").is_err());
        assert!(Settings::parse("secrets_file = \"/s.yml\"\naccounts = [\"a\", \"a\"]\n").is_err());
        assert!(Settings::parse("accounts = [\"a\"]\n").is_err());
    }

    #[test]
    fn the_file_is_found_in_order() {
        let p = |a, e, x, h| locate(a, e, x, h).unwrap();
        assert_eq!(
            p(Some("/a.toml"), Some("/e.toml"), None, None),
            PathBuf::from("/a.toml")
        );
        assert_eq!(
            p(None, Some("/e.toml"), Some("/x"), Some("/h")),
            PathBuf::from("/e.toml")
        );
        assert_eq!(
            p(None, None, Some("/x"), Some("/h")),
            PathBuf::from("/x/dedup/settings.toml")
        );
        assert_eq!(
            p(None, None, None, Some("/h")),
            PathBuf::from("/h/.config/dedup/settings.toml")
        );
        assert!(locate(None, None, None, None).is_err());
    }

    #[test]
    fn a_home_path_needs_home_and_a_plain_path_does_not() {
        let s = Settings::parse("secrets_file = \"~/s.yml\"\naccounts = [\"a\"]\n").unwrap();
        assert_eq!(s.secrets_path(Some("/h/")).unwrap(), "/h/s.yml");
        assert!(s.secrets_path(None).is_err());
        let t = Settings::parse("secrets_file = \"/abs/s.yml\"\naccounts = [\"a\"]\n").unwrap();
        assert_eq!(t.secrets_path(None).unwrap(), "/abs/s.yml");
    }
}
