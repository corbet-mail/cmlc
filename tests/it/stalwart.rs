// SPDX-FileCopyrightText: 2026 Julian Y. Richard Corbet
// SPDX-License-Identifier: LGPL-3.0-only WITH LGPL-3.0-linking-exception

//! A throwaway Stalwart mail server for the tests that use the real engine (copied from `cmll`).
//!
//! It needs no privilege: its own data directory, loopback ports, no mail leaves the machine. The
//! programs are named in the environment; without them the tests that need them say so and pass
//! without running.
//!
//! * `CMLB_TEST_STALWART`: the Stalwart server
//! * `CMLB_TEST_STALWART_CLI`: the Stalwart command line tool (sets the server up)

use cmll::{AccountId, Call, Client, Login, Secret, Value, capability};
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, Instant};

pub const DOMAIN: &str = "example.test";
const ADMIN_PASSWORD: &str = "throwaway-admin-pw";
const PASSWORD: &str = "account-pw-0123456";

pub struct Tools {
    pub stalwart: PathBuf,
    pub cli: PathBuf,
}

/// The test programs, or `None` after saying why the test does not run.
pub fn tools(test: &str) -> Option<Tools> {
    let get = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_file())
    };
    match (get("CMLB_TEST_STALWART"), get("CMLB_TEST_STALWART_CLI")) {
        (Some(stalwart), Some(cli)) => Some(Tools { stalwart, cli }),
        _ => {
            // written to the stream itself: the test runner keeps back what `eprintln!` says
            let _ = writeln!(
                std::io::stderr(),
                "{test}: skipped (set CMLB_TEST_STALWART and CMLB_TEST_STALWART_CLI to run it)"
            );
            None
        }
    }
}

/// A port below the ephemeral range that nothing holds, never given twice in this test process.
fn next_port() -> u16 {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let base = 10_000 + (std::process::id() % 400) as u16 * 50;
    loop {
        let port = base + NEXT.fetch_add(1, Ordering::SeqCst);
        assert!(port < 32_000, "no free port");
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

/// Waits, at most 20 seconds, for what the server does a little after it has answered.
pub fn until(what: &str, ready: impl FnMut() -> bool) {
    until_within(Duration::from_secs(20), what, ready);
}

pub fn until_within(bound: Duration, what: &str, mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + bound;
    while !ready() {
        assert!(Instant::now() < end, "still not after {bound:?}: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Waits until the server's text index, which follows a write a little later, finds `total` mails.
pub fn indexed(client: &Client, account: &AccountId, filter: Value, total: usize) {
    until(&filter.to_string(), || {
        found(client, account, &filter) >= total
    });
}

/// How many mails match the filter now.
pub fn found(client: &Client, account: &AccountId, filter: &Value) -> usize {
    let call = Call::new(
        "Email/query",
        serde_json::json!({"accountId": account.as_str(), "filter": filter, "limit": 1,
            "calculateTotal": true}),
        "q",
    );
    let answers = client
        .call(&[capability::CORE, capability::MAIL], &[call])
        .expect("a query");
    let answer = answers.into_iter().next().expect("an answer");
    answer.into_result().expect("a total")["total"]
        .as_u64()
        .expect("a total") as usize
}

/// A server process that ends with its holder, also when a test fails.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub struct Server {
    child: Option<Running>,
    dir: PathBuf,
    pub port: u16,
}

/// Starts the server and waits for its port. On a busy machine its database can be locked for too
/// long at the start; the server then ends, and is started again.
fn listening(mut spawn: impl FnMut() -> Child, port: u16, log: &Path) -> Running {
    for _ in 0..3 {
        let mut child = Running(spawn());
        let end = Instant::now() + Duration::from_secs(180);
        while Instant::now() < end {
            if TcpStream::connect(("127.0.0.1", port)).is_ok() {
                return child;
            }
            if child.0.try_wait().expect("the server's state").is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let tail = std::fs::read(log).unwrap_or_default();
    panic!(
        "the server did not come up; its log ends:\n{}",
        String::from_utf8_lossy(&tail[tail.len().saturating_sub(1500)..])
    );
}

impl Server {
    /// Starts a server with the accounts `one` and `two` on `example.test`; `jmap` is put into its
    /// JMAP settings (the limits).
    pub fn start(tools: &Tools, jmap: &str) -> Server {
        let (setup, port) = (next_port(), next_port());
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("stalwart-{}-{port}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("the server's folder");
        let log = dir.join("server.log");
        let config = dir.join("config.json");
        std::fs::write(
            &config,
            serde_json::json!({"@type": "Sqlite", "path": dir.join("db.sqlite")}).to_string(),
        )
        .expect("the server's config");
        let spawn = |extra: &[(&str, String)]| -> Child {
            let out = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log)
                .expect("server log");
            let mut cmd = Command::new(&tools.stalwart);
            cmd.arg(format!("--config={}", config.display()))
                .env("STALWART_RECOVERY_ADMIN", format!("admin:{ADMIN_PASSWORD}"))
                .stdin(Stdio::null())
                .stdout(out.try_clone().expect("log handle"))
                .stderr(out);
            for (k, v) in extra {
                cmd.env(k, v);
            }
            cmd.spawn().expect("start the throwaway server")
        };

        // First start, in recovery mode: it lets the registry be written before the listener exists.
        let recovery = [
            ("STALWART_RECOVERY_MODE", "true".to_owned()),
            ("STALWART_RECOVERY_MODE_PORT", setup.to_string()),
        ];
        let first = listening(|| spawn(&recovery), setup, &log);
        let plan_file = dir.join("plan.ndjson");
        std::fs::write(&plan_file, plan(port, jmap)).expect("the plan");
        let out = Command::new(&tools.cli)
            .args(["apply", "--file"])
            .arg(&plan_file)
            .env("STALWART_URL", format!("http://127.0.0.1:{setup}"))
            .env("STALWART_USER", "admin")
            .env("STALWART_PASSWORD", ADMIN_PASSWORD)
            .env("HOME", &dir)
            .output()
            .expect("run the Stalwart command line tool");
        drop(first);
        assert!(
            out.status.success(),
            "the server could not be set up:\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );

        let public = [("STALWART_PUBLIC_URL", format!("http://127.0.0.1:{port}"))];
        let child = listening(|| spawn(&public), port, &log);
        Server {
            child: Some(child),
            dir,
            port,
        }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn address(user: &str) -> String {
        format!("{user}@{DOMAIN}")
    }

    pub fn login(&self, user: &str) -> Login {
        Login::basic(&self.url(), &Self::address(user), Secret::new(PASSWORD))
    }

    pub fn client(&self, user: &str) -> Client {
        Client::connect(&self.login(user)).expect("sign in to the throwaway server")
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.child = None;
        // Kept after a failure, for its log.
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

fn plan(port: u16, jmap: &str) -> String {
    let account = |name: &str| {
        format!(
            "{{\"@type\":\"create\",\"object\":\"Account\",\"value\":{{\"{name}\":{{\"@type\":\"User\",\"name\":\"{name}\",\"domainId\":\"#dom\",\"credentials\":{{\"0\":{{\"@type\":\"Password\",\"secret\":\"{PASSWORD}\"}}}}}}}}}}\n"
        )
    };
    let mut p = format!(
        "{{\"@type\":\"create\",\"object\":\"Domain\",\"value\":{{\"dom\":{{\"name\":\"{DOMAIN}\"}}}}}}\n"
    );
    p += &format!(
        "{{\"@type\":\"create\",\"object\":\"NetworkListener\",\"value\":{{\"http1\":{{\"name\":\"http\",\"protocol\":\"http\",\"bind\":{{\"127.0.0.1:{port}\":true}},\"implicitTls\":false}}}}}}\n"
    );
    p += &account("one");
    p += &account("two");
    if !jmap.is_empty() {
        p += &format!("{{\"@type\":\"update\",\"object\":\"Jmap\",\"value\":{jmap}}}\n");
    }
    p
}
