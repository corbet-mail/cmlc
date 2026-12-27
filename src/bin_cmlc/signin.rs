// SPDX-FileCopyrightText: 2026 Julian Y. Richard Corbet
// SPDX-License-Identifier: LGPL-3.0-only WITH LGPL-3.0-linking-exception

//! The person's own sign-in in place of a stored password (`cmll::signin`). Only `sign-in` talks to
//! the person; everything else uses the session file or says which command to run.

use crate::answer::printable;
use cmll::signin::{Revocation, Session, SignIn, default_path};
use cmll::{Error, Login};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// `offline_access` is what providers give a refresh token for; `email` and `profile` are what a
/// server commonly finds the person's account by.
pub const SCOPES: [&str; 4] = ["openid", "email", "profile", "offline_access"];

fn file(session: Option<&Path>) -> cmll::Result<PathBuf> {
    session.map_or_else(default_path, |p| Ok(p.to_owned()))
}

/// A sign-in in use: the session, and the login the open connection was made with.
pub struct Signed {
    pub session: Session,
    pub login: Login,
    /// The session file, and what it held when `login` was taken from it: a login cannot be compared,
    /// but every renewal, by this program or another, rewrites the file.
    file: PathBuf,
    seen: Vec<u8>,
    /// `login` has just been renewed after a refusal and the question is about to be asked again.
    pub renewed: bool,
}

impl Signed {
    /// Server, issuer and client are those of the configuration: a session for others is refused.
    pub fn open(
        url: &str,
        issuer: &str,
        client: &str,
        session: Option<&Path>,
    ) -> cmll::Result<Signed> {
        let file = file(session)?;
        let session = Session::open(&file, url)?.only_for(issuer, client)?;
        let login = session.login()?;
        let seen = std::fs::read(&file).unwrap_or_default();
        Ok(Signed {
            session,
            login,
            file,
            seen,
            renewed: false,
        })
    }
}

/// A path as one word of a command to copy into a shell: bare where that is safe, else quoted.
/// Control characters are written as escapes (`$'...'`), so that none reaches a terminal.
fn shell_word(path: &Path) -> String {
    // a backslash separates folders on Windows and escapes elsewhere
    let plain = |c: char| {
        c.is_ascii_alphanumeric() || "/._-+=:@,%".contains(c) || cfg!(windows) && c == '\\'
    };
    match path.to_str() {
        Some(text) if !text.is_empty() && text.chars().all(plain) => text.to_owned(),
        // a Windows path holds neither a double quote nor a control character
        Some(text) if cfg!(windows) => format!("\"{text}\""),
        Some(text) if !text.chars().any(char::is_control) => {
            format!("'{}'", text.replace('\'', r"'\''"))
        }
        _ => {
            let mut word = String::from("$'");
            let escape = |word: &mut String, bytes: &[u8]| {
                for byte in bytes {
                    let _ = write!(word, "\\x{byte:02x}");
                }
            };
            for chunk in path.as_os_str().as_encoded_bytes().utf8_chunks() {
                for c in chunk.valid().chars() {
                    match c {
                        '\\' | '\'' => word.extend(['\\', c]),
                        c if c.is_control() => {
                            escape(&mut word, c.encode_utf8(&mut [0; 4]).as_bytes())
                        }
                        c => word.push(c),
                    }
                }
                escape(&mut word, chunk.invalid());
            }
            word.push('\'');
            word
        }
    }
}

/// The command that signs in for this very source, to copy into a shell.
pub fn command(config: Option<&Path>, source: &str) -> String {
    let config = config.map_or_else(String::new, |path| {
        format!(" --config {}", shell_word(path))
    });
    format!(
        "cmlc sign-in{config} --source={}",
        shell_word(Path::new(source))
    )
}

impl Signed {
    /// Takes `login` as the one to connect with; whether it may differ from the one before.
    pub fn take(&mut self, login: Login) -> bool {
        self.login = login;
        let now = std::fs::read(&self.file).unwrap_or_default();
        std::mem::replace(&mut self.seen, now) != self.seen
    }
}

pub fn said(e: &Error, command: &str) -> String {
    match e {
        Error::NotSignedIn | Error::SignInAgain => format!("{e}: run `{command}`"),
        Error::SessionFile(_) => format!(
            "{e}: run `{command}` (one session file serves the tools that name the same server, issuer and client; others need a `session` of their own)"
        ),
        _ => e.to_string(),
    }
}

pub fn sign_in(
    url: &str,
    issuer: &str,
    client: &str,
    session: Option<&Path>,
    scopes: Option<&[String]>,
    command: &str,
) -> Result<(), String> {
    let scopes: Vec<&str> = match scopes {
        Some(own) => own.iter().map(String::as_str).collect(),
        None => SCOPES.to_vec(),
    };
    let path = file(session).map_err(|e| said(&e, command))?;
    let pending = SignIn::new(issuer, client, &scopes, url)
        .start(&path)
        .map_err(|e| e.to_string())?;
    println!(
        "Open {} and enter the code {}",
        printable(pending.address()),
        printable(pending.code())
    );
    pending.wait().map_err(|e| e.to_string())?;
    println!("Signed in.");
    Ok(())
}

pub fn sign_out(
    url: &str,
    issuer: &str,
    client: &str,
    session: Option<&Path>,
    command: &str,
) -> Result<(), String> {
    let open = file(session).and_then(|path| Session::open(&path, url));
    let outcome = match open {
        Err(Error::NotSignedIn) => {
            println!("Not signed in.");
            return Ok(());
        }
        other => {
            let open = other.map_err(|e| said(&e, command))?;
            // The file may be shared: the session of another program is not this one's to end.
            let Ok(own) = open.only_for(issuer, client) else {
                return Err("that session file is signed in for another issuer or client than this source's, so it is left as it is".to_owned());
            };
            own.sign_out().map_err(|e| said(&e, command))?
        }
    };
    match outcome {
        Revocation::Revoked => println!("Signed out."),
        Revocation::NotOffered => println!(
            "Signed out here. The provider takes no token back: end the session there too, or it holds until it runs out."
        ),
        Revocation::Failed(e) => println!(
            "Signed out here, but the provider did not take the token back ({}): end the session there.",
            printable(&e.to_string())
        ),
    }
    Ok(())
}
