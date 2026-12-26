// SPDX-FileCopyrightText: 2026 Julian Y. Richard Corbet
// SPDX-License-Identifier: LGPL-3.0-only WITH LGPL-3.0-linking-exception

//! Times and answer sizes on many messages: `test --test it measure -- --ignored --nocapture`,
//! `CMLC_MEASURE_MESSAGES` for another number than 20000.

use crate::program::{Scratch, cmlc, configure};
use crate::stalwart::{Server, found, tools, until_within};
use cmlb::contract::OWNER;
use cmll::{Set, mail};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
#[ignore = "slow: fills a server with many messages"]
fn many_messages() {
    let Some(t) = tools("many_messages") else {
        return;
    };
    let many: usize = std::env::var("CMLC_MEASURE_MESSAGES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(20_000);
    let server = Server::start(&t, "");
    let client = server.client("one");
    let account = client.account(OWNER).unwrap();
    let folders = mail::folders(&client, &account).unwrap();
    let inbox = folders.by_role("inbox").unwrap().id.clone();
    let sent = folders.by_role("sent").unwrap().id.clone();
    let start = Instant::now();
    for block in (0..many).collect::<Vec<_>>().chunks(500) {
        let mut change = Set::default();
        for &i in block {
            // spread over a year up to the "now" of the questions
            let (month, day) = (6 + (i * 12 / many), 1 + i % 28);
            let (year, month) = if month > 12 {
                (2026, month - 12)
            } else {
                (2025, month)
            };
            let text = if i % 20 == 0 {
                "Can you confirm the date? Thanks."
            } else {
                "Here is the status."
            };
            change.create.insert(format!("c{i}"), json!({
                "mailboxIds": {inbox.as_str(): true},
                "keywords": {"$seen": true},
                "receivedAt": format!("{year}-{month:02}-{day:02}T{:02}:{:02}:00Z", i / 60 % 24, i % 60),
                "messageId": [format!("n{i}@mail.test")],
                "from": [{"email": format!("p{}@s{}.test", i % 997, i % 40)}],
                "to": [{"email": OWNER}],
                "subject": format!("Order {i}"),
                "textBody": [{"partId": "1", "type": "text/plain"}],
                "bodyValues": {"1": {"value": text}},
            }));
        }
        let answer = client.set(&account, "Email", change).unwrap();
        assert!(answer.complete());
    }
    // the owner's own mail, one for every tenth received, every second one a reply to it
    for block in (0..many).step_by(10).collect::<Vec<_>>().chunks(500) {
        let mut change = Set::default();
        for &i in block {
            let (month, day) = (6 + (i * 12 / many), 1 + i % 28);
            let (year, month) = if month > 12 {
                (2026, month - 12)
            } else {
                (2025, month)
            };
            let named = if i % 20 == 0 {
                format!("n{i}@mail.test")
            } else {
                format!("z{i}@mail.test")
            };
            change.create.insert(
                format!("s{i}"),
                json!({
                    "mailboxIds": {sent.as_str(): true},
                    "keywords": {"$seen": true},
                    "receivedAt": format!("{year}-{month:02}-{day:02}T23:59:00Z"),
                    "messageId": [format!("o{i}@mail.test")],
                    "inReplyTo": [named.clone()],
                    "references": [named],
                    "from": [{"email": OWNER}],
                    "to": [{"email": format!("p{}@s{}.test", i % 997, i % 40)}],
                    "subject": format!("Re: Order {i}"),
                    "textBody": [{"partId": "1", "type": "text/plain"}],
                    "bodyValues": {"1": {"value": "Yes."}},
                }),
            );
        }
        let answer = client.set(&account, "Email", change).unwrap();
        assert!(answer.complete());
    }
    let all = many + many.div_ceil(10);
    println!(
        "filled {all} messages ({many} received) in {:.0?}",
        start.elapsed()
    );
    until_within(Duration::from_secs(1800), "all indexed", || {
        found(&client, &account, &json!({"from": "test"})) == all
    });
    println!("indexed after {:.0?}", start.elapsed());
    let scratch = Scratch::new("measure");
    configure(&scratch.0, &server.url(), OWNER);
    let ask = |args: &[&str]| {
        let start = Instant::now();
        let (ok, said) = cmlc(&scratch.0, args);
        assert!(ok, "{args:?}: {said}");
        println!(
            "{:>8.0?} {:>6} bytes  cmlc {}",
            start.elapsed(),
            said.len(),
            args.join(" ")
        );
        serde_json::from_str::<serde_json::Value>(&said).unwrap()
    };
    let found = ask(&["search"]);
    ask(&["search", "--from", "s7.test", "--after", "30d"]);
    ask(&["search", "--text", "confirm", "--limit", "5"]);
    ask(&["search", "--no-lists", "--after", "30d"]);
    ask(&["folders"]);
    ask(&["count", "--by", "month"]);
    ask(&["count", "--by", "folder"]);
    ask(&["count", "--by", "folder", "--after", "30d"]);
    ask(&["count", "--by", "domain", "--after", "30d"]);
    ask(&["count", "--by", "domain"]);
    ask(&["count", "--by", "sender"]);
    let asked = ask(&["questions", "--after", "30d"]);
    println!(
        "         questions: {} asking, {} scanned, {} not scanned",
        asked["in_scanned"], asked["scanned"], asked["not_scanned_after"]
    );
    let id = found["items"][0]["id"].as_str().unwrap().to_owned();
    let shown = ask(&["show", &id]);
    ask(&["thread", &id]);
    let last = ask(&["search", "--offset", &(many - 1).to_string()]);
    let old = ask(&["show", last["items"][0]["id"].as_str().unwrap()]);
    println!("by stable id:");
    ask(&["show", old["message"]["stable_id"].as_str().unwrap()]);
    ask(&["show", shown["message"]["stable_id"].as_str().unwrap()]);
    over_mcp(&scratch.0);
}

/// The same questions to one `cmlc mcp`, twice each, and the most memory it ever held.
fn over_mcp(dir: &Path) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_cmlc"))
        .args(["--config", "cmlc.toml", "--now", "2026-05-20", "mcp"])
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let peak = |pid: u32| {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
        let line = status.lines().find(|l| l.starts_with("VmHWM:")).unwrap();
        line[6..].trim().to_owned()
    };
    let calls = [
        ("search", json!({})),
        ("count", json!({"by": "month"})),
        ("count", json!({"by": "folder"})),
        ("count", json!({"by": "sender"})),
        ("count", json!({"by": "domain"})),
        ("questions", json!({"after": "30d"})),
    ];
    for round in ["first", "later"] {
        for (name, arguments) in &calls {
            let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": name, "arguments": arguments}});
            let start = Instant::now();
            writeln!(input, "{line}").unwrap();
            let mut said = String::new();
            output.read_line(&mut said).unwrap();
            let answer: Value = serde_json::from_str(&said).unwrap();
            assert_eq!(answer["result"]["isError"], false, "{said}");
            println!(
                "mcp {round}: {:>8.0?} {:>6} bytes  {name} {arguments}; peak {}",
                start.elapsed(),
                said.len(),
                peak(child.id())
            );
        }
    }
    drop(input);
    child.wait().unwrap();
}
