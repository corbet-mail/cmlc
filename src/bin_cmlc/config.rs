// SPDX-FileCopyrightText: 2026 Julian Y. Richard Corbet
// SPDX-License-Identifier: LGPL-3.0-only WITH LGPL-3.0-linking-exception

//! `cmlc.toml`: the sources of one person's mail. One file, one person.

use cmlb::TimeZone;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The person's time zone, such as `Europe/Zurich`: days and months are its days. UTC if not given.
    pub zone: Option<String>,
    #[serde(default)]
    pub source: Vec<SourceConfig>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum SourceConfig {
    /// A JMAP server.
    Jmap {
        name: String,
        url: String,
        /// With `password`, for a server without an identity provider.
        user: Option<String>,
        /// `env:NAME` or `file:PATH`.
        password: Option<String>,
        /// The identity provider to sign in at (`cmlc sign-in`), with `client`.
        issuer: Option<String>,
        /// The id this program has at the provider.
        client: Option<String>,
        /// The session file; else the one the tools share.
        session: Option<PathBuf>,
        /// The scopes asked for; else those of [`crate::signin::SCOPES`].
        scopes: Option<Vec<String>>,
        /// The account's name in the session.
        account: String,
    },
    /// A file written by `cmli survey`: old mail, headers only.
    Inventory { name: String, path: PathBuf },
}

impl SourceConfig {
    pub fn name(&self) -> &str {
        match self {
            SourceConfig::Jmap { name, .. } | SourceConfig::Inventory { name, .. } => name,
        }
    }
}

/// The file named, else `$CMLC_CONFIG`, else the user's own; never one that merely lies in the current
/// folder, which could name a server of its own and have the password sent there.
pub fn locate(named: Option<PathBuf>) -> Result<PathBuf, String> {
    let env = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(path) = named.or_else(|| env("CMLC_CONFIG")) {
        return Ok(path);
    }
    let absolute = |name: &str| env(name).filter(|p| p.is_absolute());
    absolute("XDG_CONFIG_HOME")
        .or_else(|| absolute("HOME").map(|h| h.join(".config")))
        .map(|h| h.join("cmlc/cmlc.toml"))
        .filter(|p| p.is_file())
        .ok_or_else(|| "no configuration: name one with --config".into())
}

impl Config {
    pub fn zone(&self) -> Result<TimeZone, String> {
        match &self.zone {
            None => Ok(TimeZone::UTC),
            Some(name) => TimeZone::get(name)
                .map_err(|_| "the configured zone is not a known time zone".into()),
        }
    }

    /// What `sign-in` and `sign-out` work on: the source named, else the first that has a provider.
    #[allow(clippy::type_complexity)]
    pub fn sign_in(
        &self,
        named: Option<&str>,
    ) -> Result<(&str, &str, &str, &str, Option<&Path>, Option<&[String]>), String> {
        self.source
            .iter()
            .filter(|s| named.is_none_or(|n| s.name() == n))
            .find_map(|s| match s {
                SourceConfig::Jmap {
                    url,
                    issuer: Some(issuer),
                    client: Some(client),
                    session,
                    scopes,
                    ..
                } => Some((
                    s.name(),
                    url.as_str(),
                    issuer.as_str(),
                    client.as_str(),
                    session.as_deref(),
                    scopes.as_deref(),
                )),
                _ => None,
            })
            .ok_or_else(|| "no such source with an issuer and a client".into())
    }

    pub fn read(path: &Path) -> Result<Config, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("the configuration cannot be read: {}", e.kind()))?;
        // the parser quotes the line it refuses, which may hold an address
        let mut config: Config = toml::from_str(&text).map_err(|e| {
            let line = e.span().map_or(0, |s| {
                text[..s.start.min(text.len())].matches('\n').count() + 1
            });
            format!("the configuration is not understood (line {line})")
        })?;
        let mut names = BTreeSet::new();
        if config.source.is_empty()
            || !config
                .source
                .iter()
                .all(|s| !s.name().is_empty() && names.insert(s.name().to_owned()))
        {
            return Err(
                "the configuration needs [[source]] entries, each with a name of its own".into(),
            );
        }
        let base = path.parent().unwrap_or(Path::new("."));
        for source in &mut config.source {
            match source {
                SourceConfig::Inventory { path, .. } => *path = base.join(&*path),
                SourceConfig::Jmap {
                    user,
                    password,
                    issuer,
                    client,
                    session,
                    scopes,
                    ..
                } => {
                    let by_password = user.is_some() || password.is_some();
                    let by_provider = issuer.is_some()
                        || client.is_some()
                        || session.is_some()
                        || scopes.is_some();
                    if by_password && by_provider {
                        return Err("a server takes either user and password or issuer and client, not both".into());
                    }
                    if by_provider {
                        if issuer.is_none() || client.is_none() {
                            return Err("a sign-in needs both issuer and client".into());
                        }
                        if let Some(file) = session {
                            *file = base.join(&*file);
                        }
                        continue;
                    }
                    let (Some(_), Some(password)) = (user, password) else {
                        return Err("a server needs user and password, or issuer and client".into());
                    };
                    if let Some(file) = password.strip_prefix("file:") {
                        *password = format!("file:{}", base.join(file).display());
                    } else if !password.starts_with("env:") {
                        return Err("a password is written as env:NAME or file:PATH".into());
                    }
                }
            }
        }
        Ok(config)
    }
}

/// The password a `env:NAME` or `file:PATH` names.
pub fn password(written: &str) -> Result<String, String> {
    let value = match written.split_once(':') {
        Some(("env", name)) => {
            std::env::var(name).map_err(|_| "the password variable is not set")?
        }
        Some(("file", path)) => {
            std::fs::read_to_string(path).map_err(|e| format!("the password file: {}", e.kind()))?
        }
        _ => return Err("a password is written as env:NAME or file:PATH".into()),
    };
    Ok(value.trim_end_matches(['\n', '\r']).to_owned())
}
