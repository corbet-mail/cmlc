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
        user: String,
        /// `env:NAME` or `file:PATH`.
        password: String,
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
                SourceConfig::Jmap { password, .. } => {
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
