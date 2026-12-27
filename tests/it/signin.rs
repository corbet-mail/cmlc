// SPDX-FileCopyrightText: 2026 Julian Y. Richard Corbet
// SPDX-License-Identifier: LGPL-3.0-only WITH LGPL-3.0-linking-exception

//! The sign-in in place of a password, against a made-up identity provider and mail server, both
//! one listener on the loopback address. What `cmll` itself guards is tested there.

use crate::program::Scratch;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct State {
    /// Counts the tokens given: the newest access and refresh token carry this number.
    serial: u32,
    /// The access tokens the mail server takes, each with whom it was given for. An older one stays
    /// good until the server ends it: that is what would let held answers through.
    accepted: Vec<(String, &'static str)>,
    /// The provider no longer renews.
    ended: bool,
    /// How often the token endpoint was asked.
    asked: u32,
    /// How often the provider was asked to start a sign-in.
    devices: u32,
    /// The person the provider names: `ONE` when empty.
    person: &'static str,
    /// How long a token holds, in seconds; an hour when 0.
    lifetime: u32,
    /// The mail server refuses every token.
    refuses: bool,
    /// The token used ends at the moment the text of a mail is asked for.
    ends_at_text: bool,
    /// A new token ends the older ones.
    rotates: bool,
    /// How often the mail server refused a token, and how often in a request for a mail's text.
    rejected: u32,
    rejected_texts: u32,
    /// The mail server fails at everything.
    down: bool,
}

/// ID tokens of two made-up people: `{"sub":"a"}` and `{"sub":"b"}`.
const ONE: &str = "x.eyJzdWIiOiJhIn0.x";
const OTHER: &str = "x.eyJzdWIiOiJiIn0.x";

/// What one method answers: each person has one whole mail of their own, under the same ids and
/// states as the other's. A password (no holder) finds an empty mailbox.
fn method(holder: &str, name: &str) -> Value {
    let who = match holder {
        ONE => "Ann",
        OTHER => "Bo",
        _ => "",
    };
    let mut list = Vec::new();
    let mut ids: &[&str] = &[];
    match name {
        "Mailbox/get" => list.push(json!({"id": "f", "name": "Inbox", "role": "inbox",
            "parentId": null, "totalEmails": 1, "unreadEmails": 1})),
        "Email/query" if !who.is_empty() => ids = &["m"],
        "Email/get" if !who.is_empty() => list.push(json!({"id": "m", "threadId": "t",
            "mailboxIds": {"f": true}, "messageId": [format!("{who}@example.org")],
            "from": [{"name": format!("friend of {who}"), "email": "friend@example.org"}],
            "to": [{"name": who, "email": "someone@example.org"}],
            "receivedAt": "2025-01-01T00:00:00Z", "size": 100,
            "subject": format!("for {who}"), "preview": format!("Dear {who}"),
            "textBody": [{"partId": "1", "type": "text/plain"}],
            "bodyValues": {"1": {"value": format!("Dear {who}, are you coming?")}}})),
        "Thread/get" if !who.is_empty() => list.push(json!({"id": "t", "emailIds": ["m"]})),
        _ => {}
    }
    json!({"accountId": "a", "state": "s", "queryState": "s", "list": list, "ids": ids,
           "notFound": [], "position": 0, "total": ids.len()})
}

struct Fake {
    url: String,
    state: Arc<Mutex<State>>,
}

fn answer(state: &mut State, base: &str, path: &str, auth: &str, sent: &[u8]) -> (u16, Value) {
    match path {
        "/.well-known/openid-configuration" => (
            200,
            json!({"issuer": base, "device_authorization_endpoint": format!("{base}/device"),
                   "token_endpoint": format!("{base}/token"),
                   "revocation_endpoint": format!("{base}/revoke")}),
        ),
        "/device"
            if {
                state.devices += 1;
                true
            } =>
        {
            (
                200,
                json!({"device_code": "d", "user_code": "ABCD-EFGH",
                   "verification_uri": format!("{base}/verify"), "expires_in": 60, "interval": 1}),
            )
        }
        "/token" => {
            state.asked += 1;
            if state.ended {
                return (400, json!({"error": "invalid_grant"}));
            }
            state.serial += 1;
            let token = format!("access-{}", state.serial);
            let person = if state.person.is_empty() {
                ONE
            } else {
                state.person
            };
            if state.rotates {
                state.accepted.clear();
            }
            state.accepted.push((token.clone(), person));
            (
                200,
                json!({"access_token": token, "token_type": "Bearer", "id_token": person,
                       "expires_in": if state.lifetime == 0 { 3600 } else { state.lifetime },
                       "refresh_token": format!("refresh-{}", state.serial)}),
            )
        }
        "/revoke" => (200, json!({})),
        _ => {
            if state.down {
                return (500, json!({}));
            }
            let holder = state
                .accepted
                .iter()
                .find(|(token, _)| auth == format!("Bearer {token}"))
                .map(|(_, holder)| *holder);
            let basic = auth.starts_with("Basic ");
            if !basic && (state.refuses || holder.is_none()) {
                state.rejected += 1;
                state.rejected_texts +=
                    u32::from(String::from_utf8_lossy(sent).contains("bodyValues"));
                return (401, json!({}));
            }
            if path == "/.well-known/jmap" {
                let session = json!({
                    "capabilities": {"urn:ietf:params:jmap:core": {}, "urn:ietf:params:jmap:mail": {}},
                    "accounts": {"a": {"name": "someone@example.org", "isPersonal": true,
                        "isReadOnly": false,
                        "accountCapabilities": {"urn:ietf:params:jmap:mail": {}}}},
                    "apiUrl": format!("{base}/api/"), "downloadUrl": format!("{base}/dl/"),
                    "uploadUrl": format!("{base}/up/"), "state": "s"});
                return (200, session);
            }
            let mut calls = serde_json::from_slice::<Value>(sent).unwrap();
            let calls = calls["methodCalls"].take();
            let calls = calls.as_array().unwrap();
            let text = |call: &Value| {
                call[1]["properties"]
                    .as_array()
                    .is_some_and(|p| p.iter().any(|p| p == "bodyValues"))
            };
            if state.ends_at_text && calls.iter().any(text) {
                state.ends_at_text = false;
                state
                    .accepted
                    .retain(|(token, _)| auth != format!("Bearer {token}"));
                state.rejected += 1;
                state.rejected_texts += 1;
                return (401, json!({}));
            }
            let answers: Vec<Value> = calls
                .iter()
                .map(|call| {
                    let name = call[0].as_str().unwrap();
                    json!([name, method(holder.unwrap_or_default(), name), call[2]])
                })
                .collect();
            (
                200,
                json!({"methodResponses": answers, "sessionState": "s"}),
            )
        }
    }
}

impl Fake {
    fn start() -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State::default()));
        let (shared, base) = (state.clone(), url.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut read = BufReader::new(&stream);
                let (mut path, mut auth, mut length) = (String::new(), String::new(), 0);
                loop {
                    let mut line = String::new();
                    if read.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if path.is_empty() {
                        path = line.split(' ').nth(1).unwrap_or_default().to_owned();
                    } else if let Some((name, value)) = line.split_once(':') {
                        match name.to_ascii_lowercase().as_str() {
                            "authorization" => auth = value.trim().to_owned(),
                            "content-length" => length = value.trim().parse().unwrap(),
                            _ => {}
                        }
                    }
                }
                let mut sent = vec![0; length];
                let _ = read.read_exact(&mut sent);
                let (status, body) =
                    answer(&mut shared.lock().unwrap(), &base, &path, &auth, &sent);
                let body = body.to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Fake { url, state }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }
}

fn configure(dir: &Path, url: &str, how: &str) {
    let config = format!(
        "[[source]]\nkind = \"jmap\"\nname = \"live\"\nurl = \"{url}\"\naccount = \"someone@example.org\"\n{how}\n"
    );
    std::fs::write(dir.join("cmlc.toml"), config).unwrap();
}

fn provider(url: &str) -> String {
    format!("issuer = \"{url}\"\nclient = \"a-client\"\nsession = \"state/session.json\"")
}

fn cmlc(dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cmlc"));
    command.arg("--config").arg(dir.join("cmlc.toml"));
    command
}

fn run(dir: &Path, command: &str) -> (bool, String) {
    let out = cmlc(dir).arg(command).output().unwrap();
    let said = [out.stdout, out.stderr].concat();
    (out.status.success(), String::from_utf8(said).unwrap())
}

struct Mcp(Child, ChildStdin, BufReader<ChildStdout>);

impl Mcp {
    fn start(dir: &Path) -> Mcp {
        let mut child = cmlc(dir)
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        Mcp(child, stdin, BufReader::new(stdout))
    }

    /// Whether the question `folders` failed, and what was said.
    fn folders(&mut self) -> (bool, String) {
        self.ask("folders", json!({}))
    }

    fn ask(&mut self, tool: &str, arguments: Value) -> (bool, String) {
        let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                          "params": {"name": tool, "arguments": arguments}});
        writeln!(self.1, "{call}").unwrap();
        let mut line = String::new();
        self.2.read_line(&mut line).unwrap();
        let result = serde_json::from_str::<Value>(&line).unwrap()["result"].take();
        let text = result["content"][0]["text"].as_str().unwrap().to_owned();
        (result["isError"] == true, text)
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_person_signs_in_and_a_running_server_keeps_up() {
    let fake = Fake::start();
    let dir = Scratch::new("signin");
    configure(&dir.0, &fake.url, &provider(&fake.url));
    let mut server = Mcp::start(&dir.0);

    let advice = advice(&dir.0, "live");
    let (failed, said) = server.folders();
    assert!(failed && said.contains(&advice), "{said}");
    let (ok, said) = run(&dir.0, "folders");
    assert!(!ok && said.contains(&advice), "{said}");
    assert_eq!(fake.state().asked, 0, "nothing starts a sign-in by itself");

    let (ok, said) = run(&dir.0, "sign-in");
    assert!(
        ok && said.contains("ABCD-EFGH") && said.contains("/verify"),
        "{said}"
    );
    let (ok, said) = run(&dir.0, "folders");
    assert!(ok && said.contains("Inbox"), "{said}");
    assert!(!server.folders().0);

    // The token ends while the server runs: renewed once, and the question answered.
    let before = fake.state().asked;
    fake.state().accepted.clear();
    let (failed, said) = server.folders();
    assert!(!failed && said.contains("Inbox"), "{said}");
    assert_eq!(fake.state().asked, before + 1);

    // The sign-in itself ends.
    fake.state().accepted.clear();
    fake.state().ended = true;
    let (failed, said) = server.folders();
    assert!(failed && said.contains(&advice), "{said}");
    assert!(
        !said.contains("refresh-") && !said.contains("access-"),
        "{said}"
    );

    // A new one is taken up by the same server; `sign-out` stops it at once.
    fake.state().ended = false;
    assert!(run(&dir.0, "sign-in").0);
    assert!(!server.folders().0);
    assert!(run(&dir.0, "sign-out").0);
    let (failed, said) = server.folders();
    assert!(failed && said.contains(&advice), "{said}");
    assert_eq!(fake.state().devices, 2, "only `sign-in` starts a sign-in");
}

#[test]
fn a_session_serves_only_its_own_server_and_passwords_stay() {
    let (fake, other) = (Fake::start(), Fake::start());
    let dir = Scratch::new("signin-server");
    configure(&dir.0, &fake.url, &provider(&fake.url));
    assert!(run(&dir.0, "sign-in").0);
    configure(&dir.0, &other.url, &provider(&fake.url));
    let (ok, said) = run(&dir.0, "folders");
    assert!(!ok && said.contains("another server"), "{said}");

    std::fs::write(dir.0.join("password"), "pw\n").unwrap();
    let password = "user = \"someone@example.org\"\npassword = \"file:password\"";
    configure(&dir.0, &other.url, password);
    let (ok, said) = run(&dir.0, "folders");
    assert!(ok && said.contains("Inbox"), "{said}");
    configure(
        &dir.0,
        &other.url,
        &format!("{password}\n{}", provider(&fake.url)),
    );
    let (ok, said) = run(&dir.0, "folders");
    assert!(!ok && said.contains("not both"), "{said}");
}

#[test]
fn sign_out_leaves_the_session_of_another_client() {
    let fake = Fake::start();
    let dir = Scratch::new("not-mine");
    configure(&dir.0, &fake.url, &provider(&fake.url));
    assert!(run(&dir.0, "sign-in").0);
    let other = provider(&fake.url).replace("a-client", "another-client");
    configure(&dir.0, &fake.url, &other);
    let (ok, said) = run(&dir.0, "sign-out");
    assert!(!ok && said.contains("left as it is"), "{said}");
    assert!(dir.0.join("state/session.json").exists());
}

/// The advice for a source of the configuration in `dir`, whose path needs no quotes.
fn advice(dir: &Path, source: &str) -> String {
    let config = dir.join("cmlc.toml");
    format!(
        "run `cmlc sign-in --config {} --source={source}`",
        config.display()
    )
}

/// A signed-in MCP server that has answered for the first person and holds what it read, with the
/// stable id of their mail.
fn holding(name: &str) -> (Fake, Scratch, Mcp, String) {
    let fake = Fake::start();
    let dir = Scratch::new(name);
    configure(&dir.0, &fake.url, &provider(&fake.url));
    assert!(run(&dir.0, "sign-in").0);
    let mut server = Mcp::start(&dir.0);
    let (failed, said) = server.ask("search", json!({}));
    assert!(!failed && said.contains("for Ann"), "{said}");
    let (failed, said) = server.ask("show", json!({"id": "m"}));
    assert!(!failed && said.contains("Dear Ann"), "{said}");
    let id = serde_json::from_str::<Value>(&said).unwrap()["message"]["stable_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{said}"))
        .to_owned();
    // by an id that only what is held in memory leads to the mail with
    let (failed, said) = server.ask("show", json!({"id": id}));
    assert!(!failed && said.contains("Dear Ann"), "{said}");
    (fake, dir, server, id)
}

/// Every way to the mail, the one answered from memory first: an error each, nothing of the first.
fn nothing_of_the_first(server: &mut Mcp, id: &str) {
    for (tool, arguments) in [
        ("show", json!({"id": id})),
        ("search", json!({})),
        ("thread", json!({"id": id})),
        ("count", json!({"by": "sender"})),
        ("questions", json!({})),
        ("folders", json!({})),
    ] {
        let (failed, said) = server.ask(tool, arguments);
        assert!(failed && !said.contains("Ann"), "{tool}: {said}");
    }
}

fn sign_in_as(fake: &Fake, dir: &Path, person: &'static str) {
    fake.state().person = person;
    let (ok, said) = run(dir, "sign-in");
    assert!(ok, "{said}");
}

#[test]
fn nothing_held_is_answered_once_another_person_has_signed_in() {
    let (fake, dir, mut server, id) = holding("replaced");
    sign_in_as(&fake, &dir.0, OTHER);
    nothing_of_the_first(&mut server, &id);

    let (fake, dir, mut server, id) = holding("signed-out-between");
    assert!(run(&dir.0, "sign-out").0);
    nothing_of_the_first(&mut server, &id);
    sign_in_as(&fake, &dir.0, OTHER);
    let (failed, said) = server.ask("show", json!({"id": id}));
    assert!(failed && !said.contains("Ann"), "{said}");
    let (failed, said) = server.ask("search", json!({}));
    assert!(
        !failed && said.contains("for Bo") && !said.contains("Ann"),
        "{said}"
    );
}

#[test]
fn a_later_source_is_asked_when_an_earlier_one_fails() {
    let (fake, other) = (Fake::start(), Fake::start());
    let dir = Scratch::new("later-source");
    std::fs::write(dir.0.join("password"), "pw\n").unwrap();
    let source = |name: &str, url: &str, how: &str| {
        format!(
            "[[source]]\nkind = \"jmap\"\nname = \"{name}\"\nurl = \"{url}\"\naccount = \"someone@example.org\"\n{how}\n"
        )
    };
    let password = "user = \"someone@example.org\"\npassword = \"file:password\"";
    let config =
        source("first", &other.url, password) + &source("live", &fake.url, &provider(&fake.url));
    std::fs::write(dir.0.join("cmlc.toml"), config).unwrap();
    other.state().down = true;
    sign_in_as(&fake, &dir.0, ONE);
    let mut server = Mcp::start(&dir.0);
    let live = json!({"source": "live"});
    assert!(server.ask("search", json!({})).0);
    let (failed, said) = server.ask("search", live.clone());
    assert!(!failed && said.contains("for Ann"), "{said}");

    assert!(run(&dir.0, "sign-out").0);
    assert!(server.ask("search", json!({})).0);
    let (failed, said) = server.ask("search", live.clone());
    assert!(
        failed && said.contains(&advice(&dir.0, "live")) && !said.contains("Ann"),
        "{said}"
    );
    sign_in_as(&fake, &dir.0, OTHER);
    let (failed, said) = server.ask("search", live);
    assert!(
        !failed && said.contains("for Bo") && !said.contains("Ann"),
        "{said}"
    );
}

#[test]
fn a_refused_token_is_renewed_once_for_a_question() {
    let (fake, dir, mut server, id) = holding("renewed-once");
    fake.state().refuses = true;
    let refused = |server: &mut Mcp, tool: &str, arguments: Value, renewals: u32| {
        let before = fake.state().asked;
        let (failed, said) = server.ask(tool, arguments);
        assert!(failed && said.contains("401"), "{tool}: {said}");
        assert_eq!(fake.state().asked, before + renewals, "{tool}: {said}");
        said
    };
    // each question anew gets its one renewal, with a store that is open and without one
    for tool in ["show", "search"] {
        let arguments = match tool {
            "show" => json!({"id": id}),
            _ => json!({}),
        };
        let said = refused(&mut server, tool, arguments, 1);
        assert!(said.contains(&advice(&dir.0, "live")), "{said}");
    }
    let mut fresh = Mcp::start(&dir.0);
    refused(&mut fresh, "folders", json!({}), 1);
    // tokens this short are renewed for every use: a refusal adds one renewal, and what it gave is
    // what is used
    fake.state().refuses = false;
    fake.state().lifetime = 30;
    fake.state().accepted.clear();
    assert!(!server.folders().0);
    fake.state().refuses = true;
    refused(&mut server, "search", json!({}), 2);
}

#[test]
fn a_token_that_ends_between_two_requests_of_a_question_is_renewed_once() {
    let (fake, _dir, mut server, _id) = holding("later-request");
    let before = fake.state().asked;
    fake.state().ends_at_text = true;
    let (failed, said) = server.ask("show", json!({"id": "m"}));
    assert!(!failed && said.contains("Dear Ann"), "{said}");
    assert_eq!(fake.state().asked, before + 1);
    // the refusal is passed on at once, not tried again by size with the same token
    assert_eq!(fake.state().rejected_texts, 1);
}

#[test]
fn a_session_ended_at_a_renewal_is_forgotten() {
    let (fake, dir, mut server, id) = holding("ended");
    fake.state().accepted.clear();
    fake.state().ended = true;
    let (failed, said) = server.ask("show", json!({"id": id}));
    assert!(
        failed && said.contains(&advice(&dir.0, "live")) && !said.contains("Ann"),
        "{said}"
    );
    fake.state().ended = false;
    sign_in_as(&fake, &dir.0, OTHER);
    let (failed, said) = server.ask("search", json!({}));
    assert!(
        !failed && said.contains("for Bo") && !said.contains("Ann"),
        "{said}"
    );
}

#[test]
fn the_advice_quotes_the_configuration_and_the_source() {
    let dir = Scratch::new("advice it's");
    let config = dir.0.join("cmlc.toml");
    let source = "[[source]]\nkind = \"jmap\"\nname = \"my mail\"\nurl = \"http://127.0.0.1:1\"\naccount = \"someone@example.org\"\nissuer = \"http://127.0.0.1:1\"\nclient = \"a-client\"\nsession = \"session.json\"\n";
    std::fs::write(&config, source).unwrap();
    let quoted = format!("'{}'", config.display().to_string().replace('\'', r"'\''"));
    let wanted = format!("run `cmlc sign-in --config {quoted} --source='my mail'`");
    let (ok, said) = run(&dir.0, "folders");
    assert!(!ok && said.contains(&wanted), "{said}");
    // one named in the environment is chosen as well
    let out = Command::new(env!("CARGO_BIN_EXE_cmlc"))
        .env("CMLC_CONFIG", &config)
        .arg("folders")
        .output()
        .unwrap();
    let said = String::from_utf8(out.stderr).unwrap();
    assert!(said.contains(&wanted), "{said}");
}

#[test]
fn a_login_renewed_before_the_question_makes_a_new_connection() {
    let (fake, _dir, mut server, _id) = holding("renewed-ahead");
    fake.state().rotates = true;
    // tokens this short are renewed ahead of every use, and the older one ends with that
    fake.state().lifetime = 30;
    fake.state().accepted.clear();
    assert!(!server.ask("search", json!({})).0);
    let asked = fake.state().asked;
    let rejected = fake.state().rejected;
    let (failed, said) = server.ask("search", json!({}));
    assert!(!failed && said.contains("for Ann"), "{said}");
    assert_eq!(fake.state().asked, asked + 1);
    assert_eq!(fake.state().rejected, rejected, "the old token was sent");
}

/// Two signed-in sources on one url, each with the session file given, and an MCP server that holds
/// a mail of both.
fn two_sources(name: &str, sessions: [&str; 2]) -> (Fake, Scratch, Mcp) {
    let fake = Fake::start();
    let dir = Scratch::new(name);
    let config: String = ["a", "b"]
        .iter()
        .zip(sessions)
        .map(|(source, session)| {
            let how = provider(&fake.url).replace("state/session.json", session);
            format!(
                "[[source]]\nkind = \"jmap\"\nname = \"{source}\"\nurl = \"{}\"\naccount = \"someone@example.org\"\n{how}\n",
                fake.url
            )
        })
        .collect();
    std::fs::write(dir.0.join("cmlc.toml"), config).unwrap();
    for source in ["a", "b"] {
        let out = cmlc(&dir.0)
            .args(["sign-in", "--source", source])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    let mut server = Mcp::start(&dir.0);
    for source in ["a", "b"] {
        let (failed, said) = server.ask("show", json!({"id": "m", "source": source}));
        assert!(!failed, "{said}");
    }
    (fake, dir, server)
}

/// Asks for the mail of `source` and says how many renewals, refused requests and refused requests
/// for its text that took.
fn cost(fake: &Fake, server: &mut Mcp, source: &str) -> (bool, [u32; 3]) {
    let count = || {
        let state = fake.state();
        [state.asked, state.rejected, state.rejected_texts]
    };
    let before = count();
    let (failed, said) = server.ask("show", json!({"id": "m", "source": source}));
    assert!(failed || said.contains("are you coming"), "{said}");
    let after = count();
    (failed, std::array::from_fn(|i| after[i] - before[i]))
}

#[test]
fn each_session_file_has_its_one_renewal() {
    let (fake, _dir, mut server) = two_sources("own-files", ["state/a.json", "state/b.json"]);
    // tokens of both end: each source renews its own, once, after one refusal
    fake.state().accepted.clear();
    let (failed, [renewed, rejected, _]) = cost(&fake, &mut server, "a");
    assert_eq!((failed, renewed, rejected), (false, 1, 1));
    let (failed, [renewed, rejected, _]) = cost(&fake, &mut server, "b");
    assert_eq!((failed, renewed, rejected), (false, 1, 1));
    // the token ends as the text is asked for: refused once, renewed once
    for source in ["a", "b"] {
        fake.state().ends_at_text = true;
        assert_eq!(
            cost(&fake, &mut server, source),
            (false, [1, 1, 1]),
            "{source}"
        );
    }
    fake.state().refuses = true;
    for source in ["a", "b"] {
        let (failed, [renewed, ..]) = cost(&fake, &mut server, source);
        assert_eq!((failed, renewed), (true, 1), "{source}");
    }
}

#[test]
fn a_shared_session_file_has_one_renewal_for_both_sources() {
    let (fake, _dir, mut server) = two_sources("shared-file", ["state/one.json", "state/one.json"]);
    fake.state().accepted.clear();
    let (failed, [renewed, rejected, _]) = cost(&fake, &mut server, "a");
    assert_eq!((failed, renewed, rejected), (false, 1, 1));
    // the other source connects with what that renewal gave
    assert_eq!(cost(&fake, &mut server, "b"), (false, [0, 0, 0]));
    fake.state().ends_at_text = true;
    assert_eq!(cost(&fake, &mut server, "b"), (false, [1, 1, 1]));
    assert_eq!(cost(&fake, &mut server, "a"), (false, [0, 0, 0]));
}

#[test]
fn a_source_name_beginning_with_a_dash_is_a_command_that_runs() {
    let fake = Fake::start();
    let dir = Scratch::new("dash");
    configure(&dir.0, &fake.url, &provider(&fake.url));
    let path = dir.0.join("cmlc.toml");
    let config = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, config.replace("\"live\"", "\"-mail\"")).unwrap();
    let (ok, said) = run(&dir.0, "folders");
    assert!(!ok && said.contains(&advice(&dir.0, "-mail")), "{said}");
    let out = cmlc(&dir.0)
        .args(["sign-in", "--source=-mail"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}
