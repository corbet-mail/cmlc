//! dedup: JMAP duplicate message and shadow mailbox cleanup (metadata only).
//!
//! The accounts it may touch and the place of their passwords come from a
//! settings file (see `settings.rs` and `dedup.example.toml`); nothing private
//! is compiled in.

#![forbid(unsafe_code)]

mod jmap;
mod plan;
mod settings;

use plan::{ArchivePlan, DupCopy, Email, Mailbox, Shadow};
use settings::Settings;
use std::collections::BTreeMap;

const USAGE: &str = "usage: dedup <check|apply> [--settings FILE] [--account NAME]... [--all] [--yes] [--archive-role-only]";

fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2);
}

#[derive(Debug, PartialEq, Eq)]
enum Cmd {
    Check,
    Apply,
}

#[derive(Debug, PartialEq, Eq)]
struct Args {
    cmd: Cmd,
    accounts: Vec<String>,
    all: bool,
    yes: bool,
    archive_only: bool,
    settings: Option<String>,
}

/// Parse the arguments after the program name; `None` means a usage error.
fn parse_args(args: &[String]) -> Option<Args> {
    let cmd = match args.first().map(String::as_str) {
        Some("check") => Cmd::Check,
        Some("apply") => Cmd::Apply,
        _ => return None,
    };
    let mut a = Args {
        cmd,
        accounts: Vec::new(),
        all: false,
        yes: false,
        archive_only: false,
        settings: None,
    };
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--all" => a.all = true,
            "--yes" => a.yes = true,
            "--archive-role-only" => a.archive_only = true,
            "--account" => {
                i += 1;
                a.accounts.push(args.get(i)?.clone());
            }
            "--settings" => {
                i += 1;
                a.settings = Some(args.get(i)?.clone());
            }
            _ => return None,
        }
        i += 1;
    }
    Some(a)
}

#[derive(Debug, PartialEq, Eq)]
enum Select {
    Unknown(String),
    Usage,
}

/// The accounts a run acts on: every declared one with `--all`, else the named ones.
fn select(a: &Args, known: &[String]) -> Result<Vec<String>, Select> {
    if let Some(u) = a.accounts.iter().find(|x| !known.contains(x)) {
        return Err(Select::Unknown(u.clone()));
    }
    if a.all != a.accounts.is_empty() {
        return Err(Select::Usage);
    }
    Ok(if a.all {
        known.to_vec()
    } else {
        a.accounts.clone()
    })
}

struct Check {
    boxes: Vec<Mailbox>,
    shadows: Vec<Shadow>,
    missing: Vec<String>,
    archive: ArchivePlan,
    dup_total: usize,
    equal: Vec<DupCopy>,
    differ: usize,
    by_date: BTreeMap<String, usize>,
}

/// Verify duplicate pairs by SHA-256 of both blobs; cache keeper digests.
fn verify(
    sess: &jmap::Session,
    uid: &str,
    password: &str,
    account_id: &str,
    copies: Vec<DupCopy>,
) -> (Vec<DupCopy>, usize) {
    let mut keepers: BTreeMap<String, [u8; 32]> = BTreeMap::new();
    let mut equal = Vec::new();
    let mut differ = 0;
    for c in copies {
        let kh = match keepers.get(&c.keeper_id) {
            Some(h) => Some(*h),
            None => match jmap::blob_sha256(sess, uid, password, account_id, &c.keeper_blob) {
                Ok(h) => {
                    keepers.insert(c.keeper_id.clone(), h);
                    Some(h)
                }
                Err(e) => {
                    println!("download failed for a keeper blob: {e}");
                    None
                }
            },
        };
        let Some(kh) = kh else {
            differ += 1;
            continue;
        };
        match jmap::blob_sha256(sess, uid, password, account_id, &c.copy_blob) {
            Ok(ch) if ch == kh => equal.push(c),
            Ok(_) => differ += 1,
            Err(e) => {
                println!("download failed for a copy blob: {e}");
                differ += 1;
            }
        }
    }
    (equal, differ)
}

/// The server address and one account's password, read from the declared sops file.
fn credentials(secrets: &str, uid: &str) -> Result<(String, String), String> {
    let base_url = jmap::sops_extract(secrets, r#"["jmap_url"]"#)?;
    let password = jmap::sops_extract(secrets, &format!(r#"["mailboxes"]["{uid}"]"#))?;
    Ok((base_url, password))
}

fn check_account(secrets: &str, uid: &str) -> Result<Check, String> {
    let (base_url, password) = credentials(secrets, uid)?;
    check_with(&base_url, uid, &password)
}

fn check_with(base_url: &str, uid: &str, password: &str) -> Result<Check, String> {
    let (sess, api) = jmap::login(base_url, uid, password)?;
    let boxes = jmap::mailbox_get(&api, uid, password, &sess.account_id)?;
    let emails = jmap::email_all(&api, uid, password, &sess.account_id)?;
    let (shadows, missing) = plan::find_shadows(&boxes);
    let archive = plan::archive_plan(&boxes);
    let copies = plan::duplicate_copies(&emails);
    let dup_total = copies.len();
    let (equal, differ) = verify(&sess, uid, password, &sess.account_id, copies);
    let mut by_date: BTreeMap<String, usize> = BTreeMap::new();
    for c in &equal {
        *by_date.entry(c.date.clone()).or_default() += 1;
    }
    Ok(Check {
        boxes,
        shadows,
        missing,
        archive,
        dup_total,
        equal,
        differ,
        by_date,
    })
}

fn print_check(uid: &str, c: &Check) {
    println!("== {uid}");
    println!("mailboxes: {}", c.boxes.len());
    for t in &c.shadows {
        println!(
            "shadow {} -> {}: {} messages",
            t.shadow_name, t.target_name, t.shadow_count
        );
    }
    for m in &c.missing {
        println!("shadow {m} -> no target");
    }
    match &c.archive {
        ArchivePlan::SetRole { count, .. } => {
            println!("archive: no role yet ({count} messages) -> would set role archive");
        }
        ArchivePlan::Shadow {
            target_id, count, ..
        } => {
            let name = c
                .boxes
                .iter()
                .find(|m| &m.id == target_id)
                .map(|m| m.name.clone())
                .unwrap_or("?".to_string());
            println!("shadow Archive -> {name}: {count} messages");
        }
        ArchivePlan::None => {}
    }
    if c.dup_total > 0 {
        let dates: Vec<String> = c.by_date.iter().map(|(d, n)| format!("{d} x{n}")).collect();
        println!(
            "duplicates: {} pairs, sha256 equal {}, differ {}; second copies by date: {}",
            c.dup_total,
            c.equal.len(),
            c.differ,
            dates.join(", ")
        );
    }
}

fn trash_id(boxes: &[Mailbox]) -> Option<String> {
    boxes
        .iter()
        .find(|m| m.role.as_deref() == Some("trash"))
        .map(|m| m.id.clone())
}

fn apply_account(secrets: &str, uid: &str, archive_only: bool) -> Result<(), String> {
    let (base_url, password) = credentials(secrets, uid)?;
    let (sess, api) = jmap::login(&base_url, uid, &password)?;
    let aid = sess.account_id.clone();

    // Fresh read for the working plan.
    let mut boxes = jmap::mailbox_get(&api, uid, &password, &aid)?;
    let mut start_counts: BTreeMap<String, (String, u64, bool)> = BTreeMap::new();
    for m in &boxes {
        let is_shadow = m.role.is_none()
            && m.parent_id.is_none()
            && ["Sent", "Junk", "Trash"].contains(&m.name.as_str());
        start_counts.insert(m.id.clone(), (m.name.clone(), m.total_emails, is_shadow));
    }

    println!("== {uid}");

    // 1. Archive role.
    let mut did_archive = false;
    if let ArchivePlan::SetRole { box_id, .. } = plan::archive_plan(&boxes) {
        let resp = jmap::mailbox_set(
            &api,
            uid,
            &password,
            &aid,
            Some((&box_id, serde_json::json!({"role": "archive"}))),
            None,
        )?;
        if let Some(nu) = resp.get("notUpdated").and_then(|x| x.as_object()) {
            for (id, e) in nu {
                let t = e.get("type").and_then(|x| x.as_str()).unwrap_or("?");
                let d = e.get("description").and_then(|x| x.as_str()).unwrap_or("");
                println!("archive role notUpdated {id}: {t} {d}");
            }
        } else {
            println!("archive: role archive set");
            did_archive = true;
        }
    }
    if archive_only {
        return Ok(());
    }

    let emails: Vec<Email> = jmap::email_all(&api, uid, &password, &aid)?;
    let (_, missing) = plan::find_shadows(&boxes);
    for m in &missing {
        println!("shadow {m} -> no target");
    }
    let copies = plan::duplicate_copies(&emails);
    let (equal, differ) = verify(&sess, uid, &password, &aid, copies);

    // 2. Duplicates -> trash.
    let mut dup_moved = 0;
    if !equal.is_empty() {
        match trash_id(&boxes) {
            None => println!("duplicates: no trash mailbox, skipped"),
            Some(tid) => {
                let ids: Vec<String> = equal.iter().map(|c| c.copy_id.clone()).collect();
                let patch = serde_json::json!({"mailboxIds": {tid: true}});
                for batch in plan::batches(&ids, 100) {
                    match jmap::email_set(&api, uid, &password, &aid, &patch, &batch) {
                        Ok((ok, _)) => dup_moved += ok.len(),
                        Err(e) => println!("duplicate move batch failed: {e}"),
                    }
                }
                println!("duplicates: {dup_moved} second copies moved to trash, {differ} differ");
            }
        }
    }

    // 3+4. Shadow moves, then destroy when empty. Re-read: trashed duplicates must not be moved on.
    let emails: Vec<Email> = jmap::email_all(&api, uid, &password, &aid)?;
    boxes = jmap::mailbox_get(&api, uid, &password, &aid)?;
    let (shadows, _) = plan::find_shadows(&boxes);
    let mut moved_per_shadow: BTreeMap<String, usize> = BTreeMap::new();
    for t in &shadows {
        let ids: Vec<String> = emails
            .iter()
            .filter(|e| e.mailbox_ids.contains(&t.shadow_id))
            .map(|e| e.id.clone())
            .collect();
        let start = ids.len();
        if ids.is_empty() {
            moved_per_shadow.insert(t.shadow_id.clone(), 0);
            continue;
        }
        let patch = serde_json::json!({
            format!("mailboxIds/{}", t.shadow_id): null,
            format!("mailboxIds/{}", t.target_id): true,
        });
        let mut moved = 0;
        let mut aborted = false;
        for batch in plan::batches(&ids, 100) {
            match jmap::email_set(&api, uid, &password, &aid, &patch, &batch) {
                Ok((ok, bad)) => {
                    moved += ok.len();
                    if !bad.is_empty() {
                        println!(
                            "shadow {} aborted: notUpdated {} ({})",
                            t.shadow_name,
                            bad.len(),
                            bad.first().map(|(_, ty)| ty.clone()).unwrap_or_default()
                        );
                        aborted = true;
                        break;
                    }
                }
                Err(e) => {
                    println!("shadow {} batch failed: {e}", t.shadow_name);
                    aborted = true;
                    break;
                }
            }
        }
        moved_per_shadow.insert(t.shadow_id.clone(), moved);
        if !aborted {
            println!(
                "shadow {} -> {}: moved {moved} of {start}",
                t.shadow_name, t.target_name
            );
        }
        // 4. Destroy only when fresh count is 0 and all start mails moved.
        if !aborted {
            boxes = jmap::mailbox_get(&api, uid, &password, &aid)?;
            let fresh = boxes
                .iter()
                .find(|m| m.id == t.shadow_id)
                .map(|m| m.total_emails);
            if fresh == Some(0) && moved == start {
                let resp = jmap::mailbox_set(&api, uid, &password, &aid, None, Some(&t.shadow_id))?;
                if let Some(nd) = resp.get("notDestroyed").and_then(|x| x.as_object()) {
                    for (id, e) in nd {
                        let ty = e.get("type").and_then(|x| x.as_str()).unwrap_or("?");
                        println!("shadow {} notDestroyed {id}: {ty}", t.shadow_name);
                    }
                } else {
                    println!("shadow {} destroyed", t.shadow_name);
                }
            }
        }
    }

    // 5. Before/after table.
    boxes = jmap::mailbox_get(&api, uid, &password, &aid)?;
    let end: BTreeMap<String, u64> = boxes
        .iter()
        .map(|m| (m.id.clone(), m.total_emails))
        .collect();
    for (id, (name, before, is_shadow)) in &start_counts {
        let label = if *is_shadow {
            format!("{name} (shadow)")
        } else {
            name.clone()
        };
        match end.get(id) {
            Some(after) => println!("{label} {before} -> {after}"),
            None => println!("{label} {before} -> gone"),
        }
    }
    let (fresh_shadows, _) = plan::find_shadows(&boxes);
    let fresh_archive = plan::archive_plan(&boxes);
    if !did_archive
        && dup_moved == 0
        && moved_per_shadow.values().all(|&m| m == 0)
        && plan::is_clean(&fresh_shadows, &fresh_archive, &equal)
        && differ == 0
    {
        println!("nothing to do");
    }
    Ok(())
}

fn fail(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(2);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(a) = parse_args(&args) else { usage() };

    let env = |k: &str| std::env::var(k).ok();
    let home = env("HOME");
    let path = settings::locate(
        a.settings.as_deref(),
        env("DEDUP_SETTINGS").as_deref(),
        env("XDG_CONFIG_HOME").as_deref(),
        home.as_deref(),
    )
    .unwrap_or_else(|e| fail(&e));
    let cfg = Settings::load(&path).unwrap_or_else(|e| fail(&e));
    let secrets = cfg
        .secrets_path(home.as_deref())
        .unwrap_or_else(|e| fail(&e));
    let list = match select(&a, &cfg.accounts) {
        Ok(l) => l,
        Err(Select::Unknown(u)) => fail(&format!("unknown account: {u}")),
        Err(Select::Usage) => usage(),
    };

    if a.cmd == Cmd::Apply && !a.yes {
        // Plan identical to check, then demand --yes.
        let mut failed = false;
        for uid in &list {
            match check_account(&secrets, uid) {
                Ok(c) => print_check(uid, &c),
                Err(e) => {
                    eprintln!("{uid}: {e}");
                    failed = true;
                }
            }
        }
        eprintln!("apply needs --yes: re-run with --yes to change data (add --yes)");
        std::process::exit(if failed { 1 } else { 3 });
    }

    let mut failed = false;
    for uid in &list {
        let r = if a.cmd == Cmd::Check {
            check_account(&secrets, uid).map(|c| print_check(uid, &c))
        } else {
            apply_account(&secrets, uid, a.archive_only)
        };
        if let Err(e) = r {
            eprintln!("{uid}: {e}");
            failed = true;
        }
    }
    std::process::exit(if failed { 1 } else { 0 });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn known() -> Vec<String> {
        v(&["alice", "bob"])
    }

    #[test]
    fn arguments_parse_like_the_old_tool() {
        assert!(parse_args(&v(&[])).is_none());
        assert!(parse_args(&v(&["frob"])).is_none());
        assert!(parse_args(&v(&["check", "--bogus"])).is_none());
        assert!(parse_args(&v(&["check", "--account"])).is_none());
        assert!(parse_args(&v(&["check", "--settings"])).is_none());
        let a = parse_args(&v(&[
            "apply",
            "--all",
            "--yes",
            "--archive-role-only",
            "--settings",
            "/s.toml",
        ]))
        .unwrap();
        assert_eq!(a.cmd, Cmd::Apply);
        assert!(a.all && a.yes && a.archive_only);
        assert_eq!(a.settings.as_deref(), Some("/s.toml"));
        let b = parse_args(&v(&["check", "--account", "alice", "--account", "bob"])).unwrap();
        assert_eq!(b.accounts, ["alice", "bob"]);
    }

    #[test]
    fn accounts_come_from_the_declared_list_only() {
        let all = parse_args(&v(&["check", "--all"])).unwrap();
        assert_eq!(select(&all, &known()).unwrap(), ["alice", "bob"]);
        let one = parse_args(&v(&["check", "--account", "bob"])).unwrap();
        assert_eq!(select(&one, &known()).unwrap(), ["bob"]);
        // a name that is not declared is refused, and that check comes before the all/account one
        let bad = parse_args(&v(&["check", "--account", "mallory"])).unwrap();
        assert_eq!(
            select(&bad, &known()),
            Err(Select::Unknown("mallory".into()))
        );
        let both_bad = parse_args(&v(&["check", "--all", "--account", "mallory"])).unwrap();
        assert_eq!(
            select(&both_bad, &known()),
            Err(Select::Unknown("mallory".into()))
        );
        // all together with a named account, or neither, is a usage error
        let both = parse_args(&v(&["check", "--all", "--account", "alice"])).unwrap();
        assert_eq!(select(&both, &known()), Err(Select::Usage));
        let none = parse_args(&v(&["check"])).unwrap();
        assert_eq!(select(&none, &known()), Err(Select::Usage));
    }
}
