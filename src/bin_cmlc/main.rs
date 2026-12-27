// SPDX-FileCopyrightText: 2026 Julian Y. Richard Corbet
// SPDX-License-Identifier: LGPL-3.0-only WITH LGPL-3.0-linking-exception

//! `cmlc`: questions to one person's mail, read only, on the command line and over MCP.

#![forbid(unsafe_code)]

mod answer;
mod config;
mod inventory;
mod mcp;
mod signin;

use answer::{Args, Mail};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "cmlc", about = "Questions to your mail. Read only.")]
struct Cli {
    /// The configuration (else $CMLC_CONFIG, else ~/.config/cmlc/cmlc.toml).
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// Which source of the configuration (else the first).
    #[arg(long, global = true)]
    source: Option<String>,
    /// The answer as JSON (the default form, also without it).
    #[arg(long, global = true)]
    json: bool,
    /// Take this instant as the present (for spans such as 30d).
    #[arg(long, global = true)]
    now: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Args, Default)]
struct Filters {
    /// Whole words in subject, addresses or body.
    #[arg(long)]
    text: Option<String>,
    /// Whole words of the sender's address or name, or a whole domain; repeat for any of several.
    #[arg(long)]
    from: Vec<String>,
    /// The same for To, Cc and Bcc.
    #[arg(long)]
    to: Vec<String>,
    /// Mail with this person, both ways (From, To, Cc or Bcc); repeatable.
    #[arg(long)]
    with: Vec<String>,
    /// A role (inbox, sent, ...) or a path.
    #[arg(long)]
    folder: Option<String>,
    /// Since a day (2026-05-01), an instant, or a span back (30d, 8w, 12m).
    #[arg(long)]
    after: Option<String>,
    /// Up to and including a day, or before an instant or a span back.
    #[arg(long)]
    before: Option<String>,
    #[arg(long)]
    unread: bool,
    #[arg(long)]
    unanswered: bool,
    #[arg(long)]
    attachment: bool,
    /// Mailing list mail: `only` or `without`.
    #[arg(long)]
    lists: Option<String>,
    /// The same as `--lists without`.
    #[arg(long)]
    no_lists: bool,
    /// Also junk and trash with their subfolders.
    #[arg(long)]
    everywhere: bool,
}

#[derive(clap::Args, Default)]
struct PageArgs {
    #[arg(long)]
    limit: Option<u64>,
    /// How many to pass over.
    #[arg(long)]
    offset: Option<u64>,
    /// The `state` of the page before: says if the mail changed in between.
    #[arg(long)]
    since: Option<String>,
}

/// The other fields of an `open` object that another tool gave.
#[derive(clap::Args, Default)]
struct Open {
    /// `cml`.
    #[arg(long)]
    family: Option<String>,
    /// `message`.
    #[arg(long)]
    kind: Option<String>,
}

#[derive(Subcommand)]
enum Command {
    /// The folders with their counts.
    Folders {
        #[arg(long)]
        limit: Option<u64>,
        #[arg(long)]
        offset: Option<u64>,
    },
    /// Messages, newest first.
    Search {
        #[command(flatten)]
        filters: Filters,
        #[command(flatten)]
        page: PageArgs,
        /// With the first words of each.
        #[arg(long)]
        preview: bool,
        /// Your mail that no recipient has answered.
        #[arg(long)]
        awaiting_reply: bool,
        /// With up to this many characters of each text.
        #[arg(long)]
        max: Option<u64>,
        /// Texts without quoted and forwarded lines.
        #[arg(long)]
        own_only: bool,
        /// With `--awaiting-reply`: go on with older mail (`next_scan_from` of the last answer).
        #[arg(long)]
        scan_from: Option<u64>,
    },
    /// Messages from others that ask something, with the questions.
    Questions {
        #[command(flatten)]
        filters: Filters,
        #[command(flatten)]
        page: PageArgs,
        /// Go on with older matches (`next_scan_from` of the last answer).
        #[arg(long)]
        scan_from: Option<u64>,
    },
    /// Counts by sender, domain, recipient, folder, month or year.
    Count {
        #[arg(long)]
        by: String,
        /// `total`, `unread` or `last`, largest or latest first.
        #[arg(long)]
        sort: Option<String>,
        #[command(flatten)]
        filters: Filters,
        #[command(flatten)]
        page: PageArgs,
    },
    /// One message with its text.
    Show {
        id: String,
        /// Where in the text to go on.
        #[arg(long)]
        offset: Option<u64>,
        /// The most characters of text.
        #[arg(long)]
        max: Option<u64>,
        /// Without quoted and forwarded lines.
        #[arg(long)]
        own_only: bool,
        #[command(flatten)]
        open: Open,
    },
    /// The thread of a message, oldest first.
    Thread {
        /// Of a message of the thread.
        id: Option<String>,
        /// Or the `thread` of a row.
        #[arg(long)]
        thread: Option<String>,
        /// With up to this many characters of each text.
        #[arg(long)]
        max: Option<u64>,
        /// Texts without quoted and forwarded lines.
        #[arg(long)]
        own_only: bool,
        /// How many messages, the latest first to be taken.
        #[arg(long)]
        limit: Option<u64>,
        /// How many of the latest to pass over.
        #[arg(long)]
        offset: Option<u64>,
        #[command(flatten)]
        open: Open,
    },
    /// The same as MCP tools on standard input and output.
    Mcp,
    /// Sign in at the identity provider of the source: shows an address and a code, and waits.
    SignIn,
    /// End that sign-in, at the provider and on this machine.
    SignOut,
}

/// A command as the tool name and arguments of its MCP tool: one path for both.
fn as_call(command: &Command) -> (&'static str, Value) {
    let mut a = serde_json::Map::new();
    let mut put = |k: &str, v: Value| {
        if !v.is_null() && v != false {
            a.insert(k.into(), v);
        }
    };
    let filters = |f: &Filters, p: &PageArgs, put: &mut dyn FnMut(&str, Value)| {
        put("text", json!(f.text));
        for (key, people) in [("from", &f.from), ("to", &f.to), ("with", &f.with)] {
            if !people.is_empty() {
                put(key, json!(people));
            }
        }
        put("lists", json!(f.lists));
        put("folder", json!(f.folder));
        put("after", json!(f.after));
        put("before", json!(f.before));
        put("unread", json!(f.unread));
        put("unanswered", json!(f.unanswered));
        put("attachment", json!(f.attachment));
        put("no_lists", json!(f.no_lists));
        put("everywhere", json!(f.everywhere));
        put("limit", json!(p.limit));
        put("offset", json!(p.offset));
        put("since", json!(p.since));
    };
    let name = match command {
        Command::Folders { limit, offset } => {
            put("limit", json!(limit));
            put("offset", json!(offset));
            "folders"
        }
        Command::Search {
            filters: f,
            page,
            preview,
            awaiting_reply,
            max,
            own_only,
            scan_from,
        } => {
            filters(f, page, &mut put);
            put("preview", json!(preview));
            put("awaiting_reply", json!(awaiting_reply));
            put("max", json!(max));
            put("own_only", json!(own_only));
            put("scan_from", json!(scan_from));
            "search"
        }
        Command::Questions {
            filters: f,
            page,
            scan_from,
        } => {
            filters(f, page, &mut put);
            put("scan_from", json!(scan_from));
            "questions"
        }
        Command::Count {
            by,
            sort,
            filters: f,
            page,
        } => {
            filters(f, page, &mut put);
            put("by", json!(by));
            put("sort", json!(sort));
            "count"
        }
        Command::Show {
            id,
            offset,
            max,
            own_only,
            open,
        } => {
            put("id", json!(id));
            put("offset", json!(offset));
            put("max", json!(max));
            put("own_only", json!(own_only));
            put("family", json!(open.family));
            put("kind", json!(open.kind));
            "show"
        }
        Command::Thread {
            id,
            thread,
            max,
            own_only,
            limit,
            offset,
            open,
        } => {
            put("id", json!(id));
            put("thread", json!(thread));
            put("max", json!(max));
            put("own_only", json!(own_only));
            put("limit", json!(limit));
            put("offset", json!(offset));
            put("family", json!(open.family));
            put("kind", json!(open.kind));
            "thread"
        }
        // Not questions: `run` has dealt with them before this.
        Command::Mcp | Command::SignIn | Command::SignOut => "",
    };
    (name, Value::Object(a))
}

fn run(cli: Cli) -> Result<(), String> {
    // Whether a configuration was chosen: the advice how to sign in names that one.
    let chosen =
        cli.config.is_some() || std::env::var_os("CMLC_CONFIG").is_some_and(|v| !v.is_empty());
    let path = config::locate(cli.config)?;
    let config = config::Config::read(&path)?;
    let chosen = chosen.then(|| std::path::absolute(&path).unwrap_or_else(|_| path.clone()));
    if matches!(cli.command, Command::SignIn | Command::SignOut) {
        let (name, url, issuer, client, session, scopes) = config.sign_in(cli.source.as_deref())?;
        let again = signin::command(chosen.as_deref(), name);
        return match cli.command {
            Command::SignIn => signin::sign_in(url, issuer, client, session, scopes, &again),
            _ => signin::sign_out(url, issuer, client, session, &again),
        };
    }
    let zone = config.zone()?;
    let now = match &cli.now {
        Some(n) => {
            Some(answer::instant(n, None, &zone, false).ok_or("--now takes a day or an instant")?)
        }
        None => None,
    };
    let mut mail = Mail::new(config.source, now, zone, chosen);
    if matches!(cli.command, Command::Mcp) {
        return mcp::serve(
            &mut mail,
            cli.source.as_deref(),
            std::io::stdin().lock(),
            std::io::stdout().lock(),
        )
        .map_err(|e| format!("the pipe: {}", e.kind()));
    }
    let (name, mut args) = as_call(&cli.command);
    if let Some(source) = cli.source {
        args["source"] = json!(source);
    }
    let answer = mcp::call(&mut mail, name, Args(&args))?;
    println!("{}", answer::printable(&answer.to_string()));
    Ok(())
}

fn main() {
    if let Err(e) = run(Cli::parse()) {
        eprintln!("cmlc: {}", answer::printable(&e));
        std::process::exit(1);
    }
}
