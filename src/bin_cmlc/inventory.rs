// SPDX-FileCopyrightText: 2026 Julian Y. Richard Corbet
// SPDX-License-Identifier: LGPL-3.0-only WITH LGPL-3.0-linking-exception

//! The inventory `cmli survey` writes (SQLite), read only, loaded into the family's in-memory store. It
//! holds headers: no body, no display names, no attachments, and no subject in a file from before subjects
//! were kept.

use cmlb::*;
use rusqlite::{Connection, OpenFlags, types::ValueRef};
use std::collections::{HashMap, HashSet};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::result::Result;

pub struct Inventory {
    pub store: Memory,
    pub has_automatic: bool,
}

fn parse_automatic(
    auto_submitted: ValueRef<'_>,
    automatic: ValueRef<'_>,
    precedence: ValueRef<'_>,
) -> Option<Automatic> {
    let from_auto_submitted = match auto_submitted {
        ValueRef::Text(bytes) => {
            let s = std::str::from_utf8(bytes).ok()?.trim().to_ascii_lowercase();
            if s.starts_with("auto-generated") {
                Some(Automatic::Generated)
            } else if s.starts_with("auto-replied") {
                Some(Automatic::Replied)
            } else {
                None
            }
        }
        ValueRef::Integer(n) if n != 0 => Some(Automatic::Replied),
        _ => None,
    };
    if from_auto_submitted.is_some() {
        return from_auto_submitted;
    }
    let from_automatic = match automatic {
        ValueRef::Text(bytes) => {
            let s = std::str::from_utf8(bytes).ok()?.trim().to_ascii_lowercase();
            match s.as_str() {
                "auto-generated" | "generated" => Some(Automatic::Generated),
                "auto-replied" | "replied" => Some(Automatic::Replied),
                "bulk" => Some(Automatic::Bulk),
                _ => None,
            }
        }
        ValueRef::Integer(n) if n != 0 => Some(Automatic::Replied),
        _ => None,
    };
    if from_automatic.is_some() {
        return from_automatic;
    }
    match precedence {
        ValueRef::Text(bytes)
            if std::str::from_utf8(bytes).is_ok_and(|s| s.trim().eq_ignore_ascii_case("bulk")) =>
        {
            Some(Automatic::Bulk)
        }
        _ => None,
    }
}

fn sql(_: rusqlite::Error) -> String {
    "the inventory cannot be read (is it a file of cmli survey?)".into()
}

fn open(path: &Path) -> Result<Connection, String> {
    if !path.is_file() {
        return Err("there is no inventory at the configured path".into());
    }
    // `immutable` leaves nothing beside the file; it also ignores a log, so a file with one is not read
    let pending = ["-wal", "-journal"].iter().any(|end| {
        let mut log = path.as_os_str().to_owned();
        log.push(end);
        std::fs::metadata(log).is_ok_and(|m| m.len() > 0)
    });
    if pending {
        return Err(
            "the inventory has changes not yet written into it: let the survey end first".into(),
        );
    }
    let mut uri = String::from(if path.is_absolute() {
        "file://"
    } else {
        "file:"
    });
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            uri.push(char::from(b));
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri.push_str("?immutable=1");
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
    let db = Connection::open_with_flags(uri, flags).map_err(sql)?;
    let version: i64 = db
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(sql)?;
    if version != 1 {
        return Err(format!(
            "the inventory has schema {version}; this tool reads schema 1"
        ));
    }
    Ok(db)
}

fn role(word: &str) -> Option<FolderRole> {
    match word.trim_start_matches('\\').to_ascii_lowercase().as_str() {
        "inbox" => Some(FolderRole::Inbox),
        "archive" => Some(FolderRole::Archive),
        "drafts" | "draft" => Some(FolderRole::Drafts),
        "sent" => Some(FolderRole::Sent),
        "trash" | "bin" => Some(FolderRole::Trash),
        "junk" | "spam" => Some(FolderRole::Junk),
        _ => None,
    }
}

/// `name` names the source in every id of a folder; `account` is whose mail it was.
pub fn read(account: &str, path: &Path) -> Result<Inventory, String> {
    let db = open(path)?;
    let owner = stable_id("mailbox", account, "").to_string();
    let owner = serde_json::from_value(serde_json::json!({"mailbox": owner})).expect("an id");
    let mut folders: Vec<Folder> = Vec::new();
    let mut by_name: HashMap<String, usize> = HashMap::new();
    let mut folder = |folders: &mut Vec<Folder>, name: &str, known: Option<&str>| -> usize {
        // a folder has a name, a message a folder: the family's forms say so
        let name = if name.is_empty() { "(unnamed)" } else { name };
        *by_name.entry(name.to_owned()).or_insert_with(|| {
            folders.push(Folder {
                id: stable_id("folder", account, name).into(),
                owner,
                role: known.and_then(role).or_else(|| role(name)).map(Into::into),
                // IMAP writes the levels of a folder into its name
                path: match name
                    .split('/')
                    .filter(|p| !p.is_empty())
                    .collect::<Vec<_>>()
                {
                    levels if levels.is_empty() => vec![name.to_owned()],
                    levels => levels.into_iter().map(str::to_owned).collect(),
                },
            });
            folders.len() - 1
        })
    };

    let mut rows_of: HashMap<i64, usize> = HashMap::new();
    let mut st = db
        .prepare("SELECT id, name, role, sent FROM folders")
        .map_err(sql)?;
    let mut rows = st.query([]).map_err(sql)?;
    while let Some(row) = rows.next().map_err(sql)? {
        let name: String = row.get(1).map_err(sql)?;
        let known: Option<String> = row.get(2).map_err(sql)?;
        let sent: bool = row.get(3).map_err(sql)?;
        let at = folder(
            &mut folders,
            &name,
            known.as_deref().or(sent.then_some("sent")),
        );
        rows_of.insert(row.get(0).map_err(sql)?, at);
    }

    let mut labels: HashMap<i64, Vec<String>> = HashMap::new();
    let mut st = db
        .prepare("SELECT message, label FROM labels")
        .map_err(sql)?;
    let mut rows = st.query([]).map_err(sql)?;
    while let Some(row) = rows.next().map_err(sql)? {
        labels
            .entry(row.get(0).map_err(sql)?)
            .or_default()
            .push(row.get(1).map_err(sql)?);
    }
    let mut recipients: HashMap<i64, [Vec<Correspondent>; 3]> = HashMap::new();
    let mut st = db
        .prepare("SELECT message, field, address FROM recipients WHERE field IN ('to','cc','bcc')")
        .map_err(sql)?;
    let mut rows = st.query([]).map_err(sql)?;
    while let Some(row) = rows.next().map_err(sql)? {
        let field: String = row.get(1).map_err(sql)?;
        let at = ["to", "cc", "bcc"]
            .iter()
            .position(|f| *f == field)
            .unwrap_or(0);
        let address: String = row.get(2).map_err(sql)?;
        recipients.entry(row.get(0).map_err(sql)?).or_default()[at]
            .push(correspondent(None, &address));
    }

    let mut cols = HashSet::new();
    let mut st = db
        .prepare("SELECT name FROM pragma_table_info('messages')")
        .map_err(sql)?;
    let mut rows = st.query([]).map_err(sql)?;
    while let Some(row) = rows.next().map_err(sql)? {
        cols.insert(row.get::<_, String>(0).map_err(sql)?);
    }
    let col = |name: &'static str| if cols.contains(name) { name } else { "NULL" };
    let has_automatic = cols.contains("auto_submitted") || cols.contains("automatic");
    let query = format!(
        "SELECT id, folder, size, received, seen, flags, message_id, in_reply_to, thread, from_addr, \
         list_id, list_unsub, {}, {}, {}, {} FROM messages",
        col("subject"),
        col("auto_submitted"),
        col("automatic"),
        col("precedence"),
    );
    let mut st = db.prepare(&query).map_err(sql)?;
    let mut rows = st.query([]).map_err(sql)?;
    let mut mail = Vec::new();
    while let Some(row) = rows.next().map_err(sql)? {
        let id: i64 = row.get(0).map_err(sql)?;
        let size = row.get::<_, i64>(2).map_err(sql)?.max(0) as u64;
        let known = row.get::<_, Option<i64>>(3).map_err(sql)?;
        let received = Instant::from_unix_ms(known.unwrap_or(0).saturating_mul(1000))
            .map_err(|_| "the inventory holds a time outside the calendar")?;
        let message_header: Option<String> = row.get(6).map_err(sql)?;
        let subject: String = row
            .get::<_, Option<String>>(12)
            .map_err(sql)?
            .unwrap_or_default();
        let flags: String = row.get(5).map_err(sql)?;
        let own = rows_of.get(&row.get(1).map_err(sql)?).copied();
        let mut held: Vec<usize> = own.into_iter().collect();
        for label in labels.get(&id).into_iter().flatten() {
            held.push(folder(&mut folders, label.trim_start_matches('\\'), None));
        }
        // mail labelled as junk or trash is nowhere else, so that it is left out as on a server
        let left_out = discarded(folders.iter());
        let discarded = |i: &usize| left_out.contains(&folders[*i].id);
        if held.iter().any(discarded) {
            held.retain(discarded);
        }
        if held.is_empty() {
            held.push(folder(&mut folders, "(unfiled)", None));
        }
        let mut marks = Vec::new();
        if row.get::<_, bool>(4).map_err(sql)? {
            marks.push(Flag::Seen);
        }
        if flags.contains("\\Answered") {
            marks.push(Flag::Answered);
        }
        if flags.contains("\\Draft") {
            marks.push(Flag::Draft);
        }
        let automatic = parse_automatic(
            row.get_ref(13).map_err(sql)?,
            row.get_ref(14).map_err(sql)?,
            row.get_ref(15).map_err(sql)?,
        );
        let list_id: Option<String> = row.get(10).map_err(sql)?;
        let unsubscribe: bool = row.get(11).map_err(sql)?;
        let [to, cc, bcc] = recipients.remove(&id).unwrap_or_default();
        let thread: String = row
            .get::<_, Option<String>>(8)
            .map_err(sql)?
            .unwrap_or_default();
        // the survey's thread may be a Message-ID, which is a text of others: an id of our own instead
        let thread = match thread.is_empty() {
            true => thread,
            false => stable_id("thread", account, &thread).to_string(),
        };
        let from: Option<String> = row.get(9).map_err(sql)?;
        let message = Message {
            id: message_id(account, message_header.as_deref(), received, size, &subject).into(),
            owner,
            message_id: message_header,
            thread: stable_id("thread", account, &thread).into(),
            folders: held.iter().map(|i| folders[*i].id).collect(),
            from: from.iter().map(|a| correspondent(None, a)).collect(),
            to,
            cc,
            bcc,
            reply_to: vec![],
            sent_at: None,
            received_at: received,
            subject,
            size,
            flags: marks.into_iter().map(Into::into).collect(),
            list: (list_id.is_some() || unsubscribe).then_some(ListMark {
                list_id,
                unsubscribe,
            }),
            automatic: automatic.map(Into::into),
            in_reply_to: row.get(7).map_err(sql)?,
            attachments: vec![],
        };
        mail.push(Stored {
            message,
            handle: format!("i{id}"),
            thread,
            text: None,
            references: vec![],
            undated: known.is_none(),
        });
    }
    Ok(Inventory {
        store: Memory::new(folders, mail),
        has_automatic,
    })
}
