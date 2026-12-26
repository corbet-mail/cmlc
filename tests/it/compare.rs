// SPDX-FileCopyrightText: 2026 Julian Y. Richard Corbet
// SPDX-License-Identifier: LGPL-3.0-only WITH LGPL-3.0-linking-exception

//! `questions` and threads over a few thousand made-up mails whose truth is known:
//! `test --test it compare -- --ignored --nocapture`.

use crate::program::{Scratch, cmlc, configure};
use crate::stalwart::{Server, tools, until_within};
use cmlb::contract::OWNER;
use cmlb::{Jmap, MailStore};
use cmll::{Set, mail};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

const CASES: usize = 17;
const CONVERSATIONS: usize = 2380;

struct Mails {
    all: Vec<Value>,
    /// Subject of each incoming mail that asks: its questions and whether it was replied to.
    truth: BTreeMap<String, (Vec<String>, bool)>,
    /// First `Message-ID` of each conversation: its case and the `Message-ID`s of all its mails.
    conversations: Vec<(usize, String, BTreeSet<String>)>,
}

struct One<'a> {
    folder: &'a str,
    id: String,
    minute: usize,
    from: &'a str,
    to: &'a str,
    subject: String,
    text: String,
    refs: Vec<String>,
}

impl Mails {
    fn put(&mut self, one: One) -> &mut Value {
        let m = one.minute;
        let mut v = json!({
            "mailboxIds": {one.folder: true},
            "keywords": {"$seen": true},
            "receivedAt": format!("2026-05-{:02}T{:02}:{:02}:00Z", 1 + m / 1440, m / 60 % 24, m % 60),
            "messageId": [one.id],
            "from": [{"email": one.from}],
            "to": [{"email": one.to}],
            "subject": one.subject,
            "textBody": [{"partId": "1", "type": "text/plain"}],
            "bodyValues": {"1": {"value": one.text}},
        });
        if let Some(last) = one.refs.last() {
            v["inReplyTo"] = json!([last]);
            v["references"] = json!(one.refs);
        }
        let conversation = &mut self.conversations.last_mut().expect("a conversation").2;
        conversation.insert(one.id);
        self.all.push(v);
        self.all.last_mut().expect("just put")
    }
}

fn generate(inbox: &str, sent: &str, archive: &str, drafts: &str) -> Mails {
    let mut mails = Mails {
        all: Vec::new(),
        truth: BTreeMap::new(),
        conversations: Vec::new(),
    };
    for i in 0..CONVERSATIONS {
        let case = i % CASES;
        let who = format!("p{}@s{}.test", i % 400, i % 40);
        let first = format!("c{i}@mail.test");
        let subject = format!("Case {i}");
        let minute = i * 10;
        let question = format!("Is number {i} right?");
        mails
            .conversations
            .push((case, first.clone(), BTreeSet::new()));
        let incoming = |id: String, after: usize, subject: String, text: String, refs| One {
            folder: inbox,
            id,
            minute: minute + after,
            from: &who,
            to: OWNER,
            subject,
            text,
            refs,
        };
        let own = |folder, to, subject: String, refs: Vec<String>| One {
            folder,
            id: format!("r{i}@mail.test"),
            minute: minute + 5,
            from: OWNER,
            to,
            subject,
            text: "Yes, so it is.".to_owned(),
            refs,
        };
        let re = format!("Re: {subject}");
        let named = vec![first.clone()];
        let several: Vec<String> = (0..5)
            .map(|n| format!("Is part {n} of {i} done?"))
            .collect();
        let (text, asks, replied) = match case {
            0 => ("Here is the status.".to_owned(), vec![], false),
            8 => (question.clone(), vec![question.clone()], false),
            9 => (several.join("\n"), several.clone(), false),
            10 => (
                format!("On Monday you wrote:\n> {question}\n> Sure?\n\nIt is."),
                vec![],
                false,
            ),
            11 => (
                format!("> Was it old {i}?\n\n{question}"),
                vec![question.clone()],
                false,
            ),
            2 | 4 | 5 | 6 | 12 | 14 | 16 => (question.clone(), vec![question.clone()], true),
            _ => (question.clone(), vec![question.clone()], false),
        };
        let original = mails.put(incoming(first.clone(), 0, subject.clone(), text, vec![]));
        if case == 8 {
            original["header:Auto-Submitted:asText"] = json!("auto-replied");
        }
        if case == 12 {
            original["keywords"]["$answered"] = json!(true);
        }
        if !asks.is_empty() {
            mails.truth.insert(subject.clone(), (asks, replied));
        }
        match case {
            2 => {
                mails.put(own(sent, &who, re, named));
            }
            3 => {
                let fwd = format!("Fwd: {subject}");
                mails.put(own(sent, "third@z.test", fwd, named));
            }
            4 => {
                mails.put(own(archive, &who, re, named));
            }
            5 => {
                mails.put(own(sent, &who, format!("Other words {i}"), named));
            }
            6 => {
                let next = format!("f{i}@mail.test");
                let text = "One more detail.".to_owned();
                mails.put(incoming(next.clone(), 2, re.clone(), text, named));
                // answers the follow-up only
                mails.put(own(sent, &who, re, vec![next]));
            }
            7 => {
                let auto = mails.put(own(sent, &who, re, named));
                auto["header:Auto-Submitted:asText"] = json!("auto-replied");
            }
            13 => {
                let draft = mails.put(own(drafts, &who, re, named));
                draft["keywords"]["$draft"] = json!(true);
            }
            14 => {
                mails.put(own(sent, "third@z.test", format!("Other words {i}"), named));
            }
            16 => {
                let next = format!("f{i}@mail.test");
                let again = format!("And is {i} paid?");
                mails.put(incoming(next.clone(), 2, re.clone(), again.clone(), named));
                mails.truth.insert(re.clone(), (vec![again], true));
                mails.put(own(sent, &who, re, vec![first.clone(), next]));
            }
            _ => {}
        }
    }
    mails
}

#[test]
#[ignore = "slow: fills a server with a few thousand messages"]
fn compare_with_known_truth() {
    let Some(t) = tools("compare_with_known_truth") else {
        return;
    };
    let server = Server::start(&t, "");
    let client = server.client("one");
    let account = client.account(OWNER).unwrap();
    let folders = mail::folders(&client, &account).unwrap();
    let role = |r: &str| folders.by_role(r).unwrap().id.clone();
    let mut change = Set::default();
    change
        .create
        .insert("a".into(), json!({"name": "Filed away"}));
    client.set(&account, "Mailbox", change).unwrap();
    let all_folders = mail::folders(&client, &account).unwrap();
    let archive = &all_folders
        .list
        .iter()
        .find(|f| f.name == "Filed away")
        .unwrap()
        .id;
    let mails = generate(&role("inbox"), &role("sent"), archive, &role("drafts"));
    for (b, block) in mails.all.chunks(500).enumerate() {
        let mut change = Set::default();
        for (i, v) in block.iter().enumerate() {
            change.create.insert(format!("c{b}x{i}"), v.clone());
        }
        let answer = client.set(&account, "Email", change).unwrap();
        assert!(answer.complete(), "{:?}", answer.not_created);
    }
    until_within(Duration::from_secs(600), "all indexed", || {
        crate::stalwart::found(&client, &account, &json!({"from": "test"})) == mails.all.len()
    });

    let scratch = Scratch::new("compare");
    configure(&scratch.0, &server.url(), OWNER);
    let mut got: BTreeMap<String, Value> = BTreeMap::new();
    let mut offset = 0;
    let total = loop {
        let at = offset.to_string();
        let args = [
            "questions",
            "--after",
            "2026-05-01",
            "--limit",
            "50",
            "--offset",
            &at,
        ];
        let (ok, said) = cmlc(&scratch.0, &args);
        assert!(ok, "{said}");
        let answer: Value = serde_json::from_str(&said).unwrap();
        assert!(answer.get("next_scan_from").is_none(), "more than one scan");
        for row in answer["items"].as_array().unwrap() {
            let subject = row["untrusted"]["subject"].as_str().unwrap().to_owned();
            assert!(got.insert(subject, row.clone()).is_none(), "listed twice");
        }
        match answer["next_offset"].as_u64() {
            Some(next) => offset = next,
            None => break answer["in_scanned"].as_u64().unwrap() as usize,
        }
    };
    let case_of = |subject: &str| {
        let number: usize = subject.rsplit(' ').next().unwrap().parse().unwrap();
        number % CASES
    };
    let mut differences: BTreeMap<(usize, &str), usize> = BTreeMap::new();
    for (subject, (questions, replied)) in &mails.truth {
        let mut differs = |what| *differences.entry((case_of(subject), what)).or_insert(0) += 1;
        let Some(row) = got.get(subject) else {
            differs("not listed");
            continue;
        };
        let shown: Vec<&str> = row["untrusted"]["questions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let more = row["more_questions"].as_u64().unwrap_or(0) as usize;
        if shown != questions.iter().take(3).collect::<Vec<_>>()
            || shown.len() + more != questions.len()
        {
            differs("other questions");
        }
        if row["replied"] != *replied {
            differs("replied");
        }
    }
    for subject in got.keys().filter(|s| !mails.truth.contains_key(*s)) {
        *differences
            .entry((case_of(subject), "listed without a question"))
            .or_insert(0) += 1;
    }
    println!(
        "{} mails, {} conversations; questions: {} expected, {total} listed; differences by (case, what): {differences:?}",
        mails.all.len(),
        mails.conversations.len(),
        mails.truth.len(),
    );

    let mut store = Jmap::connect(&server.login("one"), OWNER).unwrap();
    let mut handles = BTreeMap::new();
    let mut at = 0;
    loop {
        let found = store.search(&Default::default(), at, 500).unwrap();
        at += found.items.len();
        for h in &found.items {
            handles.insert(h.message.message_id.clone().unwrap(), h.handle.clone());
        }
        if found.items.is_empty() {
            break;
        }
    }
    let mut threads: BTreeMap<usize, usize> = BTreeMap::new();
    for (case, first, expected) in &mails.conversations {
        let thread: BTreeSet<String> = store
            .thread(&handles[first])
            .unwrap()
            .into_iter()
            .filter_map(|h| h.message.message_id)
            .collect();
        if thread != *expected {
            *threads.entry(*case).or_insert(0) += 1;
        }
    }
    println!(
        "threads: {} compared, differences by case: {threads:?}",
        mails.conversations.len()
    );
    // a reply under another subject is in a thread of its own on this server (cases 5 and 14), and one
    // that also goes to somebody else than the sender is not found (case 14)
    let each = CONVERSATIONS / CASES;
    assert_eq!(differences, BTreeMap::from([((14, "replied"), each)]));
    assert_eq!(threads, BTreeMap::from([(5, each), (14, each)]));
}
