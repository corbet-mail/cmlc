// SPDX-FileCopyrightText: 2026 Julian Y. Richard Corbet
// SPDX-License-Identifier: LGPL-3.0-only WITH LGPL-3.0-linking-exception

//! Puts the made-up mail of the contract suite on a throwaway server.

use crate::stalwart::indexed;
use cmlb::contract::{self, Sample};
use cmll::{AccountId, Client, Set, Value, mail};
use serde_json::json;

fn email(folder: &str, s: &Sample) -> Value {
    let mut keywords = serde_json::Map::new();
    if s.seen {
        keywords.insert("$seen".into(), true.into());
    }
    if s.answered {
        keywords.insert("$answered".into(), true.into());
    }
    let mut email = json!({
        "mailboxIds": {folder: true},
        "keywords": keywords,
        "receivedAt": s.received,
        "messageId": [format!("{}@mail.test", s.key)],
        "from": [{"name": s.from.0, "email": s.from.1}],
        "to": [{"email": s.to}],
        "subject": s.subject,
        "textBody": [{"partId": "1", "type": "text/plain"}],
        "bodyValues": {"1": {"value": s.text}},
    });
    if let Some(parent) = s.reply_to {
        email["inReplyTo"] = json!([format!("{parent}@mail.test")]);
        email["references"] = json!([format!("{parent}@mail.test")]);
    }
    if s.list {
        email["header:List-Id:asText"] = json!("<letters.test>");
    }
    email
}

pub fn fill(client: &Client, a: &AccountId) {
    let folders = mail::folders(client, a).unwrap();
    let mut change = Set::default();
    for (n, s) in contract::mails().iter().enumerate() {
        let folder = &folders.by_role(s.folder).expect("the folder").id;
        change.create.insert(format!("c{n}"), email(folder, s));
    }
    let answer = client.set(a, "Email", change).unwrap();
    assert!(answer.complete(), "{:?}", answer.not_created);
    // the suite filters by the words of these mails
    for s in contract::mails() {
        let same = contract::mails()
            .iter()
            .filter(|o| o.from.1 == s.from.1)
            .count();
        indexed(client, a, json!({"from": s.from.1}), same);
    }
}
