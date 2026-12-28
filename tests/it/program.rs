// SPDX-FileCopyrightText: 2026 Julian Y. Richard Corbet
// SPDX-License-Identifier: LGPL-3.0-only WITH LGPL-3.0-linking-exception

use crate::stalwart::{Server, indexed, tools};
use cmlb::contract::{self, Sample};
use serde_json::{Value, json};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A folder of test data below the target folder, gone at the end unless the test failed.
pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new(name: &str) -> Scratch {
        let dir =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

/// An inventory as `cmli survey` lays it out, with the columns that are read.
fn inventory(path: &Path, mails: &[Sample]) {
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TABLE folders(id INTEGER PRIMARY KEY, name TEXT, role TEXT, sent INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE messages(id INTEGER PRIMARY KEY, folder INTEGER, size INTEGER, received INTEGER,
           seen INTEGER, flags TEXT, message_id TEXT, in_reply_to TEXT, thread TEXT, from_addr TEXT,
           list_id TEXT, list_unsub INTEGER, subject TEXT);
         CREATE TABLE recipients(message INTEGER, field TEXT, address TEXT);
         CREATE TABLE labels(message INTEGER, label TEXT);
         INSERT INTO folders VALUES (1,'INBOX','inbox',0),(2,'Sent','sent',1),(3,'Junk','junk',0);
         PRAGMA user_version = 1;",
    )
    .unwrap();
    for (n, s) in mails.iter().enumerate() {
        let folder = match s.folder {
            "sent" => 2,
            "junk" => 3,
            _ => 1,
        };
        let received = cmlb::Instant::parse(s.received).unwrap().unix_ms() / 1000;
        db.execute(
            "INSERT INTO messages VALUES (?1,?2,100,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            rusqlite::params![
                n as i64,
                folder,
                received,
                s.seen,
                if s.answered { "\\Answered" } else { "" },
                format!("{}@mail.test", s.key),
                s.reply_to.map(|p| format!("{p}@mail.test")),
                s.reply_to.unwrap_or(s.key),
                s.from.1,
                s.list.then_some("letters.test"),
                s.list,
                s.subject
            ],
        )
        .unwrap();
        db.execute(
            "INSERT INTO recipients VALUES (?1,'to',?2)",
            rusqlite::params![n as i64, s.to],
        )
        .unwrap();
    }
}

pub fn configure(dir: &Path, url: &str, user: &str) {
    std::fs::write(dir.join("password"), "account-pw-0123456\n").unwrap();
    let config = format!(
        "[[source]]\nname = \"server\"\nkind = \"jmap\"\nurl = \"{url}\"\nuser = \"{user}\"\npassword = \"file:password\"\naccount = \"{user}\"\n\n[[source]]\nname = \"old\"\nkind = \"inventory\"\npath = \"old.sqlite\"\n"
    );
    std::fs::write(dir.join("cmlc.toml"), config).unwrap();
}

pub fn cmlc(dir: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_cmlc"))
        .args(["--config", "cmlc.toml", "--now", "2026-05-20"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    let said = if out.status.success() {
        out.stdout
    } else {
        out.stderr
    };
    (out.status.success(), String::from_utf8(said).unwrap())
}

fn ask(dir: &Path, args: &[&str]) -> Value {
    let (ok, said) = cmlc(dir, args);
    assert!(ok, "{args:?}: {said}");
    println!("$ cmlc {}\n{}", args.join(" "), said.trim_end());
    serde_json::from_str(&said).unwrap()
}

#[test]
fn old_mail_is_answered_from_the_inventory() {
    let scratch = Scratch::new("inventory");
    let dir = &scratch.0;
    configure(dir, "http://127.0.0.1:1", contract::OWNER);
    inventory(&dir.join("old.sqlite"), &contract::mails());
    let before = std::fs::read(dir.join("old.sqlite")).unwrap();
    let found = ask(
        dir,
        &["--source", "old", "search", "--from", "supplier.test"],
    );
    assert_eq!(
        (found["total"].as_u64(), &found["source"]),
        (Some(2), &json!("old"))
    );
    assert_eq!(found["headers_only"], true);
    let domains = ask(dir, &["--source", "old", "count", "--by", "domain"]);
    assert_eq!(domains["messages"], 5);
    let first = &domains["untrusted_groups"][0];
    assert_eq!(
        (&first["key"], &first["total"]),
        (&json!("supplier.test"), &json!(2))
    );
    let id = found["items"][0]["id"].as_str().unwrap();
    let shown = ask(dir, &["--source", "old", "show", id]);
    assert!(shown["message"]["untrusted"].get("text").is_none());
    let (ok, said) = cmlc(dir, &["--source", "old", "questions"]);
    assert!(!ok && said.contains("headers only"), "{said}");
    assert!(!cmlc(dir, &["--source", "old", "search", "--attachment"]).0);
    assert_eq!(std::fs::read(dir.join("old.sqlite")).unwrap(), before);
}

#[test]
fn the_program_answers_from_a_server_and_over_mcp() {
    let Some(t) = tools("the_program_answers_from_a_server_and_over_mcp") else {
        return;
    };
    let server = Server::start(&t, "");
    let client = server.client("one");
    let account = client.account(contract::OWNER).unwrap();
    crate::fill::fill(&client, &account);
    let scratch = Scratch::new("program");
    let dir = &scratch.0;
    configure(dir, &server.url(), contract::OWNER);
    inventory(&dir.join("old.sqlite"), &contract::mails());

    ask(dir, &["folders"]);
    let found = ask(dir, &["search", "--from", "supplier.test", "--preview"]);
    assert_eq!(found["total"], 2);
    let quote = found["items"][0]["id"].as_str().unwrap().to_owned();
    let asked = ask(dir, &["questions", "--after", "30d"]);
    assert_eq!(asked["in_scanned"], 1);
    assert_eq!(
        asked["items"][0]["untrusted"]["questions"],
        json!(["Which colour do you want?"])
    );
    assert_eq!(asked["items"][0]["replied"], true);
    assert_eq!(ask(dir, &["questions", "--unanswered"])["in_scanned"], 0);
    assert_eq!(
        ask(dir, &["count", "--by", "month", "--no-lists"])["messages"],
        4
    );
    let shown = ask(dir, &["show", &quote, "--max", "10"]);
    assert_eq!(shown["message"]["untrusted"]["text"], "Which colo");
    assert_eq!(shown["message"]["next_offset"], 10);
    // the id of a message is the same on the server and in the inventory of the old mail
    let stable = shown["message"]["stable_id"].as_str().unwrap().to_owned();
    assert_eq!(
        ask(dir, &["show", &stable, "--max", "1"])["message"]["id"],
        quote.as_str()
    );
    let old = ask(dir, &["--source", "old", "show", &stable]);
    assert_eq!(
        old["message"]["untrusted"]["subject"],
        "Quote for the parts"
    );
    assert_eq!(ask(dir, &["thread", &quote, "--max", "100"])["total"], 2);

    let mut child = Command::new(env!("CARGO_BIN_EXE_cmlc"))
        .args(["--config", "cmlc.toml", "mcp"])
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let call = |id: u32, name: &str, args: Value| json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": args}});
    let lines = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        call(3, "count", json!({"by": "sender"})),
        call(4, "search", json!({"sender": "x"})),
    ];
    let mut input = child.stdin.take().unwrap();
    for line in &lines {
        writeln!(input, "{line}").unwrap();
    }
    drop(input);
    let out = child.wait_with_output().unwrap();
    let answers: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(answers.len(), 4);
    let tools = answers[1]["result"]["tools"].as_array().unwrap();
    assert!(
        tools
            .iter()
            .all(|t| t["annotations"]["readOnlyHint"] == true)
    );
    println!(
        "tools: {} in {} bytes",
        tools.len(),
        answers[1]["result"].to_string().len()
    );
    assert_eq!(answers[2]["result"]["isError"], false);
    assert_eq!(answers[3]["result"]["isError"], true);
}

#[test]
fn an_answer_says_what_it_does_not_cover() {
    let scratch = Scratch::new("answers");
    let dir = &scratch.0;
    configure(dir, "http://127.0.0.1:1", contract::OWNER);
    let config = std::fs::read_to_string(dir.join("cmlc.toml")).unwrap();
    std::fs::write(
        dir.join("cmlc.toml"),
        format!("zone = \"Europe/Zurich\"\n{config}"),
    )
    .unwrap();
    inventory(&dir.join("old.sqlite"), &contract::mails());
    let db = rusqlite::Connection::open(dir.join("old.sqlite")).unwrap();
    db.execute_batch(
        "UPDATE messages SET received = NULL, subject = 'undated\u{202e}\u{9b}' WHERE message_id = 'hello@mail.test';",
    )
    .unwrap();
    drop(db);
    let old = |args: &[&str]| ask(dir, &[&["--source", "old"], args].concat());

    let (_, raw) = cmlc(dir, &["--source", "old", "search"]);
    assert!(!raw.contains(['\u{202e}', '\u{9b}']) && raw.contains("\\u202e\\u009b"));
    let all = old(&["search"]);
    assert_eq!(all["items"][4]["date"], Value::Null);
    assert_eq!(all["items"][0]["date"], "2026-05-10T11:00+02:00");
    assert_eq!(all["items"][0]["untrusted"]["folder"], "INBOX");
    assert!(all["left_out"].is_string() && all.get("matched").is_none());
    let may = old(&["search", "--after", "2026-05-01", "--from", "ada"]);
    assert_eq!(may["after"], "2026-05-01T00:00+02:00");
    assert_eq!(may["matched"], "whole words");
    assert_eq!(
        (&may["total"], &may["undated_left_out"]),
        (&json!(1), &json!(1))
    );
    let state = may["state"].as_str().unwrap().to_owned();
    assert!(
        old(&["search", "--since", &state])
            .get("changed_since")
            .is_none()
    );
    assert!(old(&["search", "--since", "other"])["changed_since"].is_string());
    for args in [
        ["search", "--offset", "18446744073709551615"].as_slice(),
        &[
            "count",
            "--by",
            "sender",
            "--offset",
            "18446744073709551615",
        ],
        &["show", "i0", "--offset", "18446744073709551615"],
    ] {
        let (ok, said) = cmlc(dir, &[&["--source", "old"], args].concat());
        assert!(!ok && said.contains("at most"), "{said}");
    }
}

#[test]
fn one_message_is_counted_in_full() {
    let Some(t) = tools("one_message_is_counted_in_full") else {
        return;
    };
    let server = Server::start(&t, "");
    let client = server.client("one");
    let account = client.account(contract::OWNER).unwrap();
    let inbox = cmll::mail::folders(&client, &account)
        .unwrap()
        .by_role("inbox")
        .unwrap()
        .id
        .clone();
    let parts: String = (0..25)
        .map(|i| format!("--B\r\nContent-Type: text/plain\r\nContent-Disposition: attachment; filename=\"f{i}\"\r\n\r\nz\r\n"))
        .collect();
    let raw = format!(
        "Message-ID: <many@mail.test>\r\nFrom: first@x.test, second@x.test\r\nSubject: many\r\n\
         MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=B\r\n\r\n{parts}--B--\r\n"
    );
    let blob = client
        .upload(&account, "message/rfc822", raw.as_bytes())
        .unwrap();
    let mut one = serde_json::Map::new();
    one.insert(
        "m".into(),
        json!({"blobId": blob, "mailboxIds": {inbox.as_str(): true}}),
    );
    assert!(
        cmll::mail::import(&client, &account, one)
            .unwrap()
            .complete()
    );
    let scratch = Scratch::new("many");
    let dir = &scratch.0;
    configure(dir, &server.url(), contract::OWNER);
    indexed(&client, &account, json!({"from": "second"}), 1);
    let found = ask(dir, &["search", "--from", "second"]);
    assert_eq!(found["items"][0]["more_from"], 1);
    assert!(found["note"].as_str().unwrap().contains("very new mail"));
    let shown = ask(dir, &["show", found["items"][0]["id"].as_str().unwrap()]);
    let message = &shown["message"];
    assert_eq!(message["more_attachments"], 5);
    assert_eq!(message["untrusted"]["other_from"], json!(["second@x.test"]));
    let folders = ask(dir, &["folders"]);
    assert!(folders["folders"][0]["untrusted"]["folder"].is_string());
}

#[test]
fn new_answers_on_a_server() {
    let Some(t) = tools("new_answers_on_a_server") else {
        return;
    };
    let server = Server::start(&t, "");
    let client = server.client("one");
    let account = client.account(contract::OWNER).unwrap();
    crate::fill::fill(&client, &account);
    let scratch = Scratch::new("click-stalwart");
    let dir = &scratch.0;
    configure(dir, &server.url(), contract::OWNER);

    let both = ask(dir, &["search", "--with", "ada@supplier.test"]);
    assert_eq!(both["total"], 3);
    let thread = both["items"][0]["thread"].as_str().unwrap();
    assert_eq!(ask(dir, &["thread", "--thread", thread])["total"], 2);

    let waiting = ask(
        dir,
        &["search", "--awaiting-reply", "--after", "2026-05-01"],
    );
    assert_eq!(waiting["total"], 1);
    assert_eq!(
        waiting["items"][0]["untrusted"]["subject"],
        "Re: Quote for the parts"
    );

    let recipients = ask(dir, &["count", "--by", "recipient", "--folder", "sent"]);
    assert_eq!(recipients["messages"], 1);
    assert_eq!(
        recipients["untrusted_groups"][0]["key"],
        "ada@supplier.test"
    );

    let inclusive = ask(
        dir,
        &["search", "--after", "2026-05-02", "--before", "2026-05-02"],
    );
    assert_eq!(inclusive["total"], 1);
    assert_eq!(
        inclusive["items"][0]["untrusted"]["subject"],
        "Quote for the parts"
    );
}

#[test]
fn old_search_does_not_combine_words_across_recipients() {
    let scratch = Scratch::new("old-recipients");
    let dir = &scratch.0;
    configure(dir, "http://127.0.0.1:1", contract::OWNER);
    let path = dir.join("old.sqlite");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE folders(id INTEGER PRIMARY KEY, name TEXT, role TEXT, sent INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE messages(id INTEGER PRIMARY KEY, folder INTEGER, size INTEGER, received INTEGER,
           seen INTEGER, flags TEXT, message_id TEXT, in_reply_to TEXT, thread TEXT, from_addr TEXT,
           list_id TEXT, list_unsub INTEGER, subject TEXT);
         CREATE TABLE recipients(message INTEGER, field TEXT, address TEXT);
         CREATE TABLE labels(message INTEGER, label TEXT);
         INSERT INTO folders VALUES (1,'INBOX','inbox',0);
         INSERT INTO messages VALUES (1,1,100,1777626000,1,'','m1@example.org',NULL,'t1','sender@example.org',NULL,0,'Hi');
         INSERT INTO recipients VALUES (1,'to','ada@work.example'),(1,'to','bob@home.example');
         PRAGMA user_version = 1;",
    )
    .unwrap();
    drop(db);
    let found = ask(
        dir,
        &["--source", "old", "search", "--with", "ada@home.example"],
    );
    assert_eq!(found["total"], 0);
}

#[test]
fn old_awaiting_reply_ignores_out_of_office_and_refuses_without_auto_column() {
    let scratch = Scratch::new("old-ooo");
    let dir = &scratch.0;
    configure(dir, "http://127.0.0.1:1", contract::OWNER);

    // Inventory with auto_submitted header column: OOO must not count as an answer.
    let db = rusqlite::Connection::open(dir.join("old.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TABLE folders(id INTEGER PRIMARY KEY, name TEXT, role TEXT, sent INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE messages(id INTEGER PRIMARY KEY, folder INTEGER, size INTEGER, received INTEGER,
           seen INTEGER, flags TEXT, message_id TEXT, in_reply_to TEXT, thread TEXT, from_addr TEXT,
           list_id TEXT, list_unsub INTEGER, subject TEXT, auto_submitted TEXT);
         CREATE TABLE recipients(message INTEGER, field TEXT, address TEXT);
         CREATE TABLE labels(message INTEGER, label TEXT);
         INSERT INTO folders VALUES (1,'INBOX','inbox',0),(2,'Sent','sent',1);
         INSERT INTO messages VALUES (1,2,100,1777626000,1,'','s1@example.org',NULL,'t1','one@example.test',NULL,0,'Quote',NULL);
         INSERT INTO recipients VALUES (1,'to','alice@example.org');
         INSERT INTO messages VALUES (2,1,100,1777629600,1,'','r1@example.org','s1@example.org','t1','alice@example.org',NULL,0,'Out of office','auto-replied');
         INSERT INTO recipients VALUES (2,'to','one@example.test');
         PRAGMA user_version = 1;",
    )
    .unwrap();
    drop(db);
    let waiting = ask(dir, &["--source", "old", "search", "--awaiting-reply"]);
    assert_eq!(waiting["total"], 1);
    assert_eq!(waiting["items"][0]["untrusted"]["subject"], "Quote");

    // Inventory without auto_submitted/automatic column: must fail loudly.
    std::fs::remove_file(dir.join("old.sqlite")).unwrap();
    let db = rusqlite::Connection::open(dir.join("old.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TABLE folders(id INTEGER PRIMARY KEY, name TEXT, role TEXT, sent INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE messages(id INTEGER PRIMARY KEY, folder INTEGER, size INTEGER, received INTEGER,
           seen INTEGER, flags TEXT, message_id TEXT, in_reply_to TEXT, thread TEXT, from_addr TEXT,
           list_id TEXT, list_unsub INTEGER, subject TEXT);
         CREATE TABLE recipients(message INTEGER, field TEXT, address TEXT);
         CREATE TABLE labels(message INTEGER, label TEXT);
         INSERT INTO folders VALUES (1,'INBOX','inbox',0),(2,'Sent','sent',1);
         INSERT INTO messages VALUES (1,2,100,1777626000,1,'','s1@example.org',NULL,'t1','one@example.test',NULL,0,'Quote');
         INSERT INTO recipients VALUES (1,'to','alice@example.org');
         INSERT INTO messages VALUES (2,1,100,1777629600,1,'','r1@example.org','s1@example.org','t1','alice@example.org',NULL,0,'Out of office');
         INSERT INTO recipients VALUES (2,'to','one@example.test');
         PRAGMA user_version = 1;",
    )
    .unwrap();
    drop(db);
    let (ok, said) = cmlc(dir, &["--source", "old", "search", "--awaiting-reply"]);
    assert!(!ok, "expected failure without auto column, got: {said}");
}
