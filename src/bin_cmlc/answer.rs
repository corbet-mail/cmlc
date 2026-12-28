// SPDX-FileCopyrightText: 2026 Julian Y. Richard Corbet
// SPDX-License-Identifier: LGPL-3.0-only WITH LGPL-3.0-linking-exception

//! The questions and their answers as short JSON. Whatever other people wrote stands under `untrusted`.

use crate::config::{self, SourceConfig};
use crate::inventory;
use crate::signin::{self, Signed};
use cmlb::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::result::Result;

/// The most messages `questions` reads the text of at a time.
const SCANNED: usize = 5000;
/// The largest number an argument takes.
const NUMBER_LIMIT: u64 = u32::MAX as u64;
/// The most entries of a list of one message (recipients, senders, attachments) shown.
const SHOWN: usize = 20;
/// The most addresses or domains one argument takes.
pub const PEOPLE: usize = 100;

fn zoned(t: Instant, zone: &TimeZone) -> jiff::ZonedDateTime {
    jiff::Timestamp::from_millisecond(t.unix_ms())
        .unwrap_or_default()
        .to_zoned_datetime(zone.clone())
}

fn day_boundary(day: jiff::civil::Date, zone: &TimeZone) -> Option<Instant> {
    let dt = day.to_datetime(jiff::civil::Time::midnight());
    let ts = match zone.to_ambiguous_timestamp(dt).offset() {
        jiff::tz::AmbiguousOffset::Unambiguous { offset } => offset.to_timestamp(dt).ok()?,
        jiff::tz::AmbiguousOffset::Gap { after, .. } => {
            let probe = after.to_timestamp(dt).ok()?;
            zone.following(probe).next()?.timestamp()
        }
        jiff::tz::AmbiguousOffset::Fold { before, after } => {
            let before_ts = before.to_timestamp(dt).ok()?;
            if before_ts.to_zoned_datetime(zone.clone()).date() >= day {
                before_ts
            } else {
                after.to_timestamp(dt).ok()?
            }
        }
    };
    Instant::from_unix_ms(ts.as_millisecond()).ok()
}

/// An instant (RFC 3339, also to the minute and with the RFC 9557 zone in brackets); a day, month or year of the
/// zone (`2026-05-01`, `2026-05`, `2026`); or with `now` a span back (`30d`, `8w`, `12m`, `2y`; months and years
/// by the calendar). Of a day, month or year the beginning, or with `end` the beginning of the next one: as an
/// exclusive bound that includes it.
pub fn instant(text: &str, now: Option<Instant>, zone: &TimeZone, end: bool) -> Option<Instant> {
    let from_ms = |ms: i64| Instant::from_unix_ms(ms).ok();
    if let Ok(t) = Instant::parse(text) {
        return Some(t);
    }
    if text.contains(['T', 't']) {
        let t: jiff::Timestamp = text.parse().ok()?;
        return from_ms(t.as_millisecond());
    }
    if let Some(unit) = text.chars().last().filter(char::is_ascii_alphabetic) {
        let number: i64 = text[..text.len() - 1]
            .parse()
            .ok()
            .filter(|n| (0..=36_500).contains(n))?;
        let span = match unit {
            'd' => jiff::Span::new().try_days(number),
            'w' => jiff::Span::new().try_weeks(number),
            'm' => jiff::Span::new().try_months(number),
            'y' => jiff::Span::new().try_years(number),
            _ => return None,
        }
        .ok()?;
        return from_ms(
            zoned(now?, zone)
                .checked_sub(span)
                .ok()?
                .timestamp()
                .as_millisecond(),
        );
    }
    let (first, step) = match text.len() {
        10 => (text.to_owned(), jiff::Span::new().days(1)),
        7 => (format!("{text}-01"), jiff::Span::new().months(1)),
        4 => (format!("{text}-01-01"), jiff::Span::new().years(1)),
        _ => return None,
    };
    let mut day: jiff::civil::Date = first.parse().ok()?;
    if end {
        day = day.checked_add(step).ok()?;
    }
    day_boundary(day, zone)
}

/// One line in which control, direction and line separator characters are written as `\uXXXX`: a
/// text of others cannot steer the terminal or reorder what is read. For JSON and for plain text
/// (compact JSON holds no control character of its own, so none of its own is touched).
pub fn printable(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        match c {
            '\0'..='\u{1f}'
            | '\u{7f}'..='\u{9f}'
            | '\u{61c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out
}

/// The arguments of a tool, already checked against its schema.
#[derive(Clone, Copy)]
pub struct Args<'a>(pub &'a Value);

impl Args<'_> {
    pub fn text(&self, key: &str) -> Option<String> {
        self.0[key].as_str().map(str::to_owned)
    }
    pub fn number(&self, key: &str, default: usize) -> Result<usize, String> {
        match self.0[key].as_u64() {
            None => Ok(default),
            Some(n) if n <= NUMBER_LIMIT => Ok(n as usize),
            Some(_) => Err(format!("`{key}` is at most {NUMBER_LIMIT}")),
        }
    }
    pub fn flag(&self, key: &str) -> bool {
        self.0[key] == true
    }
    /// The people an argument names: one address or domain, or a list of them.
    pub fn people(&self, key: &str) -> Vec<String> {
        match &self.0[key] {
            Value::String(one) => vec![one.clone()],
            Value::Array(all) => all
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        }
    }
}

pub struct Mail {
    sources: Vec<SourceConfig>,
    open: HashMap<String, Box<dyn MailStore>>,
    inventory_automatic: HashMap<String, bool>,
    /// The sign-ins of the sources that have one, by name.
    signed: HashMap<String, Signed>,
    fixed_now: Option<Instant>,
    zone: TimeZone,
    /// The configuration that was chosen, for the advice how to sign in.
    config: Option<PathBuf>,
}

/// At most `max` characters.
fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

fn who(c: &Correspondent) -> String {
    let address = address_of(c);
    let shown = serde_json::to_value(c).unwrap_or_default();
    match shown["unresolved"]["name"].as_str() {
        Some(name) => cut(&format!("{name} <{address}>"), 120),
        None => cut(&address, 120),
    }
}

/// A time to the minute with the offset, in the zone.
fn minute(t: Instant, zone: &TimeZone) -> String {
    zoned(t, zone).strftime("%Y-%m-%dT%H:%M%:z").to_string()
}

/// A query bound formatted precisely enough to round-trip without losing sub-minute precision.
fn bound(t: Instant, zone: &TimeZone) -> String {
    let z = zoned(t, zone);
    let ms = t.unix_ms().rem_euclid(1000);
    if ms != 0 {
        format!(
            "{}.{:03}{}",
            z.strftime("%Y-%m-%dT%H:%M:%S"),
            ms,
            z.strftime("%:z")
        )
    } else if z.second() != 0 {
        z.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string()
    } else {
        z.strftime("%Y-%m-%dT%H:%M%:z").to_string()
    }
}

/// The folder paths a message is in.
fn folders_of(hit: &Hit, folders: &[FolderInfo]) -> String {
    let all: Vec<String> = folders
        .iter()
        .filter(|f| hit.message.folders.contains(&f.folder.id))
        .map(|f| path_text(&f.folder.path))
        .collect();
    cut(&all.join(", "), 200)
}

/// One message in a list: short, the words of others under `untrusted`.
fn row(hit: &Hit, folders: &[FolderInfo], zone: &TimeZone) -> Value {
    let m = &hit.message;
    let has = |f: Flag| m.flags.iter().any(|x| x.known() == Some(&f));
    let mut flags = Vec::new();
    if !has(Flag::Seen) {
        flags.push("unread");
    }
    if has(Flag::Answered) {
        flags.push("answered");
    }
    if hit.has_attachment {
        flags.push("attachment");
    }
    if m.list.is_some() {
        flags.push("list");
    }
    let date = (!hit.undated).then(|| minute(m.received_at, zone));
    let mut row = json!({"id": hit.handle, "date": date});
    if !flags.is_empty() {
        row["flags"] = json!(flags);
    }
    if m.from.len() > 1 {
        row["more_from"] = json!(m.from.len() - 1);
    }
    if !hit.thread.is_empty() {
        row["thread"] = json!(hit.thread);
    }
    row["untrusted"] = json!({"from": m.from.first().map(who), "subject": cut(&m.subject, 160),
        "folder": folders_of(hit, folders)});
    for (key, list) in [("to", &m.to[..]), ("cc", &m.cc[..]), ("bcc", &m.bcc[..])] {
        if !list.is_empty() {
            row["untrusted"][key] = json!(list.iter().take(SHOWN).map(who).collect::<Vec<_>>());
            if list.len() > SHOWN {
                row[format!("more_{key}")] = json!(list.len() - SHOWN);
            }
        }
    }
    if !m.attachments.is_empty() {
        row["untrusted"]["attachments"] = json!(
            m.attachments
                .iter()
                .take(SHOWN)
                .map(|x| json!({"name": x.name.as_deref().map(|n| cut(n, 200)),
                    "type": cut(&x.media_type, 100), "size": x.size}))
                .collect::<Vec<_>>()
        );
        if m.attachments.len() > SHOWN {
            row["more_attachments"] = json!(m.attachments.len() - SHOWN);
        }
    }
    if let Some(list) = &m.list {
        row["untrusted"]["list"] = match &list.list_id {
            Some(id) => json!({"id": cut(id, 200)}),
            None => json!({}),
        };
    }
    row
}

/// The text of a message in a row of a list, cut at `max` characters.
fn add_text(row: &mut Value, text: &Text, max: usize, own_only: bool) {
    let shown = match own_only {
        true => {
            let (own, quoted) = own_text(&text.text);
            if quoted > 0 {
                row["quoted_lines_left_out"] = json!(quoted);
            }
            own
        }
        false => text.text.clone(),
    };
    let length = shown.chars().count();
    row["untrusted"]["text"] = json!(cut(&shown, max));
    if text.cut || length > max {
        row["text_cut"] = json!(true);
        row["text_length"] = json!(length);
    }
    if text.garbled {
        row["text_garbled"] = json!(true);
    }
    if text.partly {
        row["text_partly"] = json!(true);
    }
    if !text.hidden.is_empty() {
        row["hidden_text"] = json!(true);
    }
}

/// `max` and `own_only` of a list: asking for the writer's own lines asks for the text.
fn text_wanted(a: Args) -> Result<(usize, bool), String> {
    let own_only = a.flag("own_only");
    let max = a.number("max", if own_only { 4000 } else { 0 })?.min(4000);
    Ok((max, own_only))
}

/// What `questions_in` found in one text.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Asked {
    pub questions: Vec<String>,
    /// Lines left out because they quote another message.
    pub quoted: usize,
}

/// The line under which mail programs put a whole forwarded or answered message.
fn is_separator(line: &str, next: Option<&str>) -> bool {
    let low = line.to_lowercase();
    (line.starts_with("-----") && ["message", "nachricht"].iter().any(|w| low.contains(w)))
        || low == "begin forwarded message:"
        || (line.starts_with("________") && next.is_some_and(|n| n.starts_with("From:")))
}

/// Each line of a text, `None` where it quotes another message, and how many such lines with something on them
/// there are. With `signature_ends` nothing from the signature on is kept.
fn unquoted(text: &str, signature_ends: bool) -> (Vec<Option<&str>>, usize) {
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    // the next line with something on it, found once for all: searched each time it costs the square
    let mut following = vec![None; lines.len()];
    let mut full = None;
    for (i, line) in lines.iter().copied().enumerate().rev() {
        following[i] = full;
        if !line.is_empty() {
            full = Some(line.trim());
        }
    }
    let mut own = Vec::new();
    let mut quoted = 0;
    for (i, line) in lines.iter().copied().enumerate() {
        let bare = line.trim();
        if is_separator(bare, following[i]) {
            quoted += lines[i..].iter().filter(|l| !l.trim().is_empty()).count();
            break;
        }
        if signature_ends && bare == "--" {
            break;
        }
        if bare.starts_with('>')
            || (bare.ends_with("wrote:") && following[i].is_some_and(|n| n.starts_with('>')))
        {
            quoted += 1;
            own.push(None);
            continue;
        }
        own.push(Some(line));
    }
    (own, quoted)
}

/// A text without quoted and forwarded lines, and how many were left out.
pub fn own_text(text: &str) -> (String, usize) {
    let (lines, quoted) = unquoted(text, false);
    let own = lines.into_iter().flatten().collect::<Vec<_>>().join("\n");
    (own.trim().to_owned(), quoted)
}

/// The sentences that end with a question mark, in the writer's own lines: quoted lines, the line that
/// introduces them, forwarded messages and the signature are left out. No model: a question without the
/// mark is not found.
pub fn questions_in(text: &str) -> Asked {
    let (lines, quoted) = unquoted(text, true);
    let mut asked = Asked {
        quoted,
        ..Asked::default()
    };
    let mut own = String::new();
    for line in lines {
        match line.map(str::trim) {
            Some(line) if !line.is_empty() => {
                own.push_str(line);
                own.push(' ');
            }
            _ => own.push('\u{2029}'),
        }
    }
    let closes = |c: char| {
        matches!(
            c,
            ')' | ']'
                | '}'
                | '"'
                | '\''
                | '»'
                | '«'
                | '”'
                | '“'
                | '’'
                | '」'
                | '』'
                | '）'
                | '】'
                | '》'
        )
    };
    // in Greek the semicolon asks, written as U+037E or as the plain sign
    let greek = {
        let letters = own.chars().filter(|c| c.is_alphabetic());
        let (mut greek, mut other) = (0usize, 0usize);
        for c in letters {
            match c {
                '\u{370}'..='\u{3ff}' | '\u{1f00}'..='\u{1fff}' => greek += 1,
                _ => other += 1,
            }
        }
        greek > other
    };
    let asks = |c: char| {
        matches!(c, '?' | '？' | '؟' | '︖' | '﹖' | '⁇' | '⁈' | '⁉')
            || (greek && matches!(c, ';' | '\u{37e}'))
    };
    // these end a sentence also where no space follows
    let ends_alone = |c: char| {
        matches!(
            c,
            '？' | '؟' | '︖' | '﹖' | '⁇' | '⁈' | '⁉' | '。' | '！' | '．'
        )
    };
    let stops = |c: char| matches!(c, '.' | '!') || asks(c) || ends_alone(c);
    let mut sentence = String::new();
    let mut asking = false;
    let mut chars = own.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{2029}' {
            sentence.push(c);
        }
        let mut ends = false;
        if stops(c) {
            asking = asks(c);
            let mut alone = ends_alone(c);
            while let Some(n) = chars.peek().copied().filter(|n| closes(*n) || stops(*n)) {
                asking |= asks(n);
                alone |= ends_alone(n);
                sentence.push(n);
                chars.next();
            }
            ends = alone
                || chars
                    .peek()
                    .is_none_or(|n| n.is_whitespace() || *n == '\u{2029}');
        } else if !closes(c) && !c.is_whitespace() && c != '\u{2029}' {
            asking = false;
        }
        if ends || c == '\u{2029}' || chars.peek().is_none() {
            if asking {
                asked.questions.push(sentence.trim().to_owned());
            }
            asking = false;
            sentence.clear();
        }
    }
    asked
}

/// Says how a question was understood and what its answer does not cover.
fn describe(answer: &mut Value, q: &Query, headers_only: bool, zone: &TimeZone) {
    for (key, at) in [("after", q.after), ("before", q.before)] {
        if let Some(at) = at {
            answer[key] = json!(bound(at, zone));
        }
    }
    if !q.everywhere && q.folder.is_none() {
        answer["left_out"] =
            json!("junk and trash with their subfolders (everywhere takes them in)");
    }
    let people = !(q.from.is_empty() && q.to.is_empty() && q.with.is_empty());
    if q.text.is_some() || people {
        answer["matched"] = json!("whole words");
        if !headers_only {
            answer["note"] =
                json!("very new mail may be missing: the server indexes text after a delay");
        }
    }
}

/// Whether what was read fits with the page before it (`since`: its `state`).
fn tell_state(answer: &mut Value, a: Args, state: &str, changed: bool, undated: usize) {
    answer["state"] = json!(state);
    if changed {
        answer["changed_while_reading"] = json!(true);
    }
    if a.text("since").is_some_and(|since| since != state) {
        answer["changed_since"] =
            json!("the mail changed since that page: entries may repeat or be missing");
    }
    if undated > 0 {
        answer["undated_left_out"] = json!(undated);
    }
}

/// The matches from the `from`th on, at most [`SCANNED`] of them, and what of them is to be looked into.
struct Scan {
    hits: Vec<Hit>,
    from: usize,
    at: usize,
    total: usize,
    state: String,
    changed: bool,
    undated: usize,
    looked_at: usize,
}

impl Scan {
    fn read(
        store: &mut dyn MailStore,
        query: &Query,
        from: usize,
        wanted: impl Fn(&Hit) -> bool,
    ) -> Result<Scan, Error> {
        let mut s = Scan {
            hits: Vec::new(),
            from,
            at: from,
            total: 0,
            state: String::new(),
            changed: false,
            undated: 0,
            looked_at: 0,
        };
        while s.at - from < SCANNED {
            let found = store.search(query, s.at, SCANNED - (s.at - from))?;
            s.total = found.total;
            s.undated = found.undated;
            s.looked_at = s.looked_at.max(found.looked_at);
            s.changed |= found.changed || (!s.state.is_empty() && s.state != found.state);
            if s.state.is_empty() {
                s.state = found.state;
            }
            if found.items.is_empty() {
                break;
            }
            s.at += found.items.len();
            s.hits.extend(found.items.into_iter().filter(|h| wanted(h)));
            // no further request only to hear that there is nothing more
            if s.at >= s.total {
                break;
            }
        }
        Ok(s)
    }

    /// Says how far the matches were read, and how to go on.
    fn tell(&self, answer: &mut Value, a: Args) {
        tell_state(answer, a, &self.state, self.changed, self.undated);
        answer["matches"] = json!(self.total);
        answer["scan_from"] = json!(self.from);
        answer["scanned"] = json!(self.at - self.from);
        if self.looked_at > 0 {
            answer["looked_at"] = json!(self.looked_at);
        }
        if self.from.min(self.total) > 0 {
            answer["not_scanned_before"] = json!(self.from.min(self.total));
        }
        if self.total > self.at {
            answer["not_scanned_after"] = json!(self.total - self.at);
            if self.at > self.from {
                answer["next_scan_from"] = json!(self.at);
            }
        }
    }
}

/// The folders of these roles.
fn with_role(folders: &[FolderInfo], roles: &[FolderRole]) -> Vec<FolderInfo> {
    folders
        .iter()
        .filter(|f| {
            let role = f.folder.role.as_ref().and_then(|r| r.known());
            role.is_some_and(|r| roles.contains(r))
        })
        .cloned()
        .collect()
}

fn lies_in(hit: &Hit, folders: &[FolderInfo]) -> bool {
    folders
        .iter()
        .any(|f| hit.message.folders.contains(&f.folder.id))
}

impl Mail {
    pub fn new(
        sources: Vec<SourceConfig>,
        fixed_now: Option<Instant>,
        zone: TimeZone,
        config: Option<PathBuf>,
    ) -> Mail {
        Mail {
            config,
            zone,
            sources,
            open: HashMap::new(),
            inventory_automatic: HashMap::new(),
            signed: HashMap::new(),
            fixed_now,
        }
    }

    fn now(&self) -> Instant {
        self.fixed_now.unwrap_or_else(|| {
            let ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default();
            Instant::from_unix_ms(ms.as_millis() as i64).expect("the clock is within the calendar")
        })
    }

    pub fn query(&self, a: Args) -> Result<Query, String> {
        let at = |key: &str| {
            match a.text(key) {
            Some(t) => instant(&t, Some(self.now()), &self.zone, key == "before")
                .map(Some)
                .ok_or_else(|| {
                    format!("`{key}` takes a day (2026-05-01), an instant (2026-05-01T09:00+02:00) or a span back (30d, 8w, 12m, 2y)")
                }),
            None => Ok(None),
        }
        };
        let lists = match (a.text("lists").as_deref(), a.flag("no_lists")) {
            (Some("only"), true) => {
                return Err("`no_lists` means `lists` = without: give only one of the two".into());
            }
            (Some("only"), false) => Some(true),
            (Some("without"), _) | (None, true) => Some(false),
            _ => None,
        };
        Ok(Query {
            text: a.text("text"),
            from: a.people("from"),
            to: a.people("to"),
            with: a.people("with"),
            folder: a.text("folder"),
            after: at("after")?,
            before: at("before")?,
            unread: a.flag("unread"),
            unanswered: a.flag("unanswered"),
            attachment: a.flag("attachment"),
            lists,
            everywhere: a.flag("everywhere"),
            zone: Some(self.zone.clone()),
        })
    }

    /// The store of the source asked for, and the head every answer starts with.
    fn source(
        &mut self,
        a: Args,
    ) -> Result<(&mut Box<dyn MailStore>, SourceConfigView, Value), Error> {
        let at = match a.text("source") {
            Some(name) => self
                .sources
                .iter()
                .position(|s| s.name() == name)
                .ok_or_else(|| {
                    let names: Vec<&str> = self.sources.iter().map(|s| s.name()).collect();
                    Error::from(format!(
                        "there is no such source; `source` takes one of: {} (left out: {})",
                        names.join(", "),
                        names[0]
                    ))
                })?,
            None => 0,
        };
        let others: Vec<&str> = self
            .sources
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != at)
            .map(|(_, s)| s.name())
            .collect();
        let mut head = json!({"source": self.sources[at].name(),
            "zone": self.zone.iana_name().unwrap_or("UTC")});
        if !others.is_empty() {
            head["other_sources"] = json!(others);
        }
        let name = self.sources[at].name().to_owned();
        let mut view = match &self.sources[at] {
            SourceConfig::Jmap { account, .. } => SourceConfigView {
                account: account.clone(),
                headers_only: false,
                has_automatic: true,
            },
            SourceConfig::Inventory { .. } => SourceConfigView {
                account: self.account(),
                headers_only: true,
                has_automatic: self
                    .inventory_automatic
                    .get(&name)
                    .copied()
                    .unwrap_or(false),
            },
        };
        if view.headers_only {
            head["headers_only"] = json!(true);
        }
        // Asked before every question, also one that an open store answers: after `sign-out`, or
        // once the sign-in has ended, nothing is read with a token still in memory.
        if let SourceConfig::Jmap {
            url,
            issuer: Some(issuer),
            client: Some(client),
            session,
            ..
        } = &self.sources[at]
        {
            let fresh = match self.signed.get_mut(&name) {
                // The second try of a question, after a refusal: the login that the renewal gave
                // is the one used. Asking again here could renew a second time.
                Some(signed) if signed.renewed => {
                    signed.renewed = false;
                    Ok(None)
                }
                // Reconnect on every login: another program may have renewed the session file,
                // and a login cannot be compared with the one before.
                Some(signed) => signed.session.login().map(|login| {
                    #[cfg(test)]
                    signin::after_login();
                    signed.login = login;
                    self.open.remove(&name);
                    None
                }),
                None => Signed::open(url, issuer, client, session.as_deref()).map(Some),
            };
            match fresh {
                Ok(Some(signed)) => {
                    self.open.remove(&name);
                    self.signed.insert(name.clone(), signed);
                }
                Ok(None) => {}
                Err(e) => return Err(self.lost(&name, e).into()),
            }
        }
        if !self.open.contains_key(&name) {
            let store: Box<dyn MailStore> = match &self.sources[at] {
                SourceConfig::Jmap {
                    url,
                    user,
                    password,
                    account,
                    ..
                } => {
                    let login = match (self.signed.get(&name), user, password) {
                        (Some(signed), ..) => signed.login.clone(),
                        (None, Some(user), Some(password)) => {
                            let secret = cmll::Secret::new(config::password(password)?);
                            cmll::Login::basic(url, user, secret)
                        }
                        _ => return Err("the source has no sign-in".into()),
                    };
                    Box::new(Jmap::connect(&login, account)?)
                }
                SourceConfig::Inventory { path, .. } => {
                    let inv = inventory::read(&view.account, path)?;
                    self.inventory_automatic
                        .insert(name.clone(), inv.has_automatic);
                    view.has_automatic = inv.has_automatic;
                    Box::new(inv.store)
                }
            };
            self.open.insert(name.clone(), store);
        }
        let store = self.open.get_mut(&name).expect("opened");
        store.begin_question();
        Ok((store, view, head))
    }

    /// What to say of a failed sign-in. One that has ended is forgotten, with the store made from it,
    /// so that a long-running server takes up the next `sign-in` as a new one.
    fn lost(&mut self, name: &str, e: cmll::Error) -> String {
        if matches!(e, cmll::Error::NotSignedIn | cmll::Error::SignInAgain) {
            self.signed.remove(name);
            self.open.remove(name);
        }
        signin::said(&e, &self.command(name))
    }

    /// The source a question goes to: the one named, else the first.
    fn name_of(&self, a: Args) -> String {
        a.text("source")
            .unwrap_or_else(|| self.sources[0].name().to_owned())
    }

    fn command(&self, source: &str) -> String {
        signin::command(self.config.as_deref(), source)
    }

    /// The command that signs in for the source of this question.
    pub fn advice(&self, a: Args) -> String {
        self.command(&self.name_of(a))
    }

    /// After the server refused a question: renews the token of a sign-in, and says that the
    /// question is worth asking once more.
    pub fn renewed(&mut self, a: Args) -> Result<bool, String> {
        let name = self.name_of(a);
        let Some(signed) = self.signed.get_mut(&name) else {
            return Ok(false);
        };
        match signed.session.login_after_refusal(&signed.login) {
            Ok(login) => {
                #[cfg(test)]
                signin::after_login();
                signed.login = login;
                signed.renewed = true;
                self.open.remove(&name);
                Ok(true)
            }
            Err(e) => Err(self.lost(&name, e)),
        }
    }

    /// The person's account: that of the first server source. It makes ids of old mail equal to those the
    /// same message gets on the server.
    fn account(&self) -> String {
        self.sources
            .iter()
            .find_map(|s| match s {
                SourceConfig::Jmap { account, .. } => Some(account.clone()),
                SourceConfig::Inventory { .. } => None,
            })
            .unwrap_or_default()
    }

    pub fn folders(&mut self, a: Args) -> Result<Value, Error> {
        let (offset, limit) = (
            a.number("offset", 0)?,
            a.number("limit", 200)?.clamp(1, 1000),
        );
        let (store, _, mut answer) = self.source(a)?;
        let mut all = store.folders()?;
        all.sort_by(|a, b| {
            let ap = path_text(&a.folder.path);
            let bp = path_text(&b.folder.path);
            (ap.to_lowercase(), ap, a.folder.id.to_string()).cmp(&(
                bp.to_lowercase(),
                bp,
                b.folder.id.to_string(),
            ))
        });
        let rows: Vec<Value> = all
            .iter()
            .skip(offset)
            .take(limit)
            .map(|f| {
                let mut row = json!({"total": f.total, "unread": f.unread,
                    "untrusted": {"folder": cut(&path_text(&f.folder.path), 200)}});
                if let Some(role) = f.folder.role.as_ref() {
                    row["role"] = json!(role);
                }
                row
            })
            .collect();
        answer["total"] = json!(all.len());
        if !rows.is_empty() && offset + rows.len() < all.len() {
            answer["next_offset"] = json!(offset + rows.len());
        }
        answer["folders"] = json!(rows);
        Ok(answer)
    }

    pub fn search(&mut self, a: Args) -> Result<Value, Error> {
        if a.flag("awaiting_reply") {
            return self.awaiting(a);
        }
        if !a.0["scan_from"].is_null() {
            return Err(
                "`scan_from` goes with `awaiting_reply`; page other searches with `offset`".into(),
            );
        }
        let query = self.query(a)?;
        let (offset, limit) = (a.number("offset", 0)?, a.number("limit", 20)?.clamp(1, 100));
        let (max, own_only) = text_wanted(a)?;
        let zone = self.zone.clone();
        let (store, view, mut answer) = self.source(a)?;
        view.check(&query)?;
        describe(&mut answer, &query, view.headers_only, &zone);
        let folders = store.folders()?;
        let found = store.search(&query, offset, limit)?;
        tell_state(&mut answer, a, &found.state, found.changed, found.undated);
        answer["total"] = json!(found.total);
        if found.looked_at > 0 {
            answer["looked_at"] = json!(found.looked_at);
        }
        let texts = match max {
            0 => vec![None; found.items.len()],
            _ => {
                let handles: Vec<String> = found.items.iter().map(|h| h.handle.clone()).collect();
                store.texts(&handles)?
            }
        };
        let rows: Vec<Value> = found
            .items
            .iter()
            .zip(texts)
            .map(|(h, text)| {
                let mut r = row(h, &folders, &zone);
                if a.flag("preview") && !h.preview.is_empty() {
                    r["untrusted"]["preview"] = json!(cut(&h.preview, 160));
                }
                if let Some(text) = text {
                    add_text(&mut r, &text, max, own_only);
                }
                r
            })
            .collect();
        if !rows.is_empty() && offset + rows.len() < found.total {
            answer["next_offset"] = json!(offset + rows.len());
        }
        answer["items"] = json!(rows);
        Ok(answer)
    }

    /// The owner's mail that no recipient has answered: the mirror of `replied`.
    fn awaiting(&mut self, a: Args) -> Result<Value, Error> {
        if !a.0["from"].is_null() {
            return Err(
                "with `awaiting_reply` the sender is you; pick the recipient with `to` or `with`"
                    .into(),
            );
        }
        let mut query = self.query(a)?;
        let (offset, limit) = (a.number("offset", 0)?, a.number("limit", 20)?.clamp(1, 100));
        let from = a.number("scan_from", 0)?;
        let (max, own_only) = text_wanted(a)?;
        let zone = self.zone.clone();
        let now = zoned(self.now(), &zone).date();
        let (store, view, mut answer) = self.source(a)?;
        view.check(&query)?;
        if !view.has_automatic {
            return Err(
                "this inventory holds no automatic-reply header and cannot answer `awaiting_reply`; give a server source in `source`"
                    .into(),
            );
        }
        let folders = store.folders()?;
        let owner = view.account.to_lowercase();
        let sent = with_role(&folders, &[FolderRole::Sent]);
        let drafts = with_role(&folders, &[FolderRole::Drafts]);
        // The owner may write from more than one address: whatever the sent folder was sent from is theirs.
        let mut own = vec![owner.clone()];
        if query.folder.is_none() && query.everywhere && !sent.is_empty() {
            let in_sent = Query {
                folder: Some("sent".into()),
                ..Query::default()
            };
            let senders = store.count(&in_sent, Group::Sender)?.groups;
            own.extend(
                senders
                    .into_iter()
                    .map(|g| g.key)
                    .filter(|g| g.contains('@')),
            );
            own.sort();
            own.dedup();
        }
        // only the mail asked about is read: sent, or with everywhere / no sent folder what carries an address of the owner
        if query.folder.is_none() {
            match sent.is_empty() || query.everywhere {
                true => query.from = own.clone(),
                false => query.folder = Some("sent".into()),
            }
        }
        describe(&mut answer, &query, view.headers_only, &zone);
        let scan = Scan::read(&mut **store, &query, from, |h| {
            let m = &h.message;
            let from_addrs: Vec<String> = m.from.iter().map(address_of).collect();
            (lies_in(h, &sent) || from_addrs.iter().any(|a| own.contains(a)))
                && !lies_in(h, &drafts)
                && !m.flags.iter().any(|f| f.known() == Some(&Flag::Draft))
                && m.automatic.is_none()
                && m.to.iter().chain(&m.cc).chain(&m.bcc).any(|c| {
                    let a = address_of(c);
                    a != owner && !from_addrs.contains(&a)
                })
        })?;
        scan.tell(&mut answer, a);
        let answered = store.answered_by_others(&scan.hits)?;
        let waiting: Vec<&Hit> = scan
            .hits
            .iter()
            .zip(answered)
            .filter_map(|(h, done)| (!done).then_some(h))
            .collect();
        let page: Vec<&Hit> = waiting.iter().skip(offset).take(limit).copied().collect();
        let texts = match max {
            0 => vec![None; page.len()],
            _ => {
                let handles: Vec<String> = page.iter().map(|h| h.handle.clone()).collect();
                store.texts(&handles)?
            }
        };
        let rows: Vec<Value> = page
            .iter()
            .zip(texts)
            .map(|(h, text)| {
                let mut r = row(h, &folders, &zone);
                if a.flag("preview") && !h.preview.is_empty() {
                    r["untrusted"]["preview"] = json!(cut(&h.preview, 160));
                }
                if !h.undated {
                    let sent = zoned(h.message.received_at, &zone).date();
                    let days = sent.until((jiff::Unit::Day, now)).map(|s| s.get_days());
                    r["waiting_days"] = json!(days.unwrap_or(0).max(0));
                }
                if let Some(text) = text {
                    add_text(&mut r, &text, max, own_only);
                }
                r
            })
            .collect();
        answer["total"] = json!(waiting.len());
        if !rows.is_empty() && offset + rows.len() < waiting.len() {
            answer["next_offset"] = json!(offset + rows.len());
        }
        answer["items"] = json!(rows);
        Ok(answer)
    }

    pub fn questions(&mut self, a: Args) -> Result<Value, Error> {
        let query = self.query(a)?;
        let (offset, limit) = (a.number("offset", 0)?, a.number("limit", 10)?.clamp(1, 50));
        let from = a.number("scan_from", 0)?;
        let zone = self.zone.clone();
        let (store, view, mut answer) = self.source(a)?;
        if view.headers_only {
            return Err(
                "this source holds headers only: there is no text to find questions in; give a server source in `source`".into(),
            );
        }
        describe(&mut answer, &query, false, &zone);
        let folders = store.folders()?;
        let own = with_role(&folders, &[FolderRole::Sent, FolderRole::Drafts]);
        let owner = view.account.to_lowercase();
        // from others: not what lies in sent or drafts, not what the owner wrote
        let scan = Scan::read(&mut **store, &query, from, |h| {
            !lies_in(h, &own) && !h.message.from.iter().any(|c| address_of(c) == owner)
        })?;
        scan.tell(&mut answer, a);
        let hits = scan.hits;
        let handles: Vec<String> = hits.iter().map(|h| h.handle.clone()).collect();
        let texts = store.texts(&handles)?;
        let mut asking = Vec::new();
        let (mut partly, mut quoted) = (Vec::new(), 0);
        let mut hiding = Vec::new();
        for (h, text) in hits.into_iter().zip(texts) {
            let mut text = text.unwrap_or_default();
            if text.cut
                && let Some(all) = store.full_text(&h.handle)?
            {
                text = all;
            }
            if !text.hidden.is_empty() {
                hiding.push(h.handle.clone());
            }
            if text.cut || text.garbled || text.partly {
                partly.push(h.handle.clone());
            }
            let found = questions_in(&text.text);
            quoted += found.quoted;
            if !found.questions.is_empty() {
                asking.push((h, found, !text.hidden.is_empty()));
            }
        }
        if !partly.is_empty() {
            answer["partly_read"] = json!({"count": partly.len(),
                "ids": partly.iter().take(SHOWN).collect::<Vec<_>>()});
        }
        if !hiding.is_empty() {
            answer["with_hidden_text"] = json!({"count": hiding.len(),
                "ids": hiding.iter().take(SHOWN).collect::<Vec<_>>()});
        }
        if quoted > 0 {
            answer["quoted_lines_left_out"] = json!(quoted);
        }
        let asking_hits: Vec<Hit> = asking.iter().map(|(h, ..)| h.clone()).collect();
        let replies = store.replied(&asking_hits)?;
        if replies.marks_only {
            answer["replied_from"] =
                json!("only the mark answered: there is no sent folder to look in");
        }
        let mut rows = Vec::new();
        for ((h, found, hidden), replied) in asking.iter().zip(replies.replied) {
            if query.unanswered && replied {
                continue;
            }
            let mut r = row(h, &folders, &zone);
            r["replied"] = json!(replied);
            if *hidden {
                r["hidden_text"] = json!(true);
            }
            r["untrusted"]["questions"] = json!(
                found
                    .questions
                    .iter()
                    .take(3)
                    .map(|q| cut(q, 200))
                    .collect::<Vec<_>>()
            );
            if found.questions.len() > 3 {
                r["more_questions"] = json!(found.questions.len() - 3);
            }
            if found.quoted > 0 {
                r["quoted_lines_left_out"] = json!(found.quoted);
            }
            rows.push(r);
        }
        let total = rows.len();
        answer["total"] = json!(total);
        answer["in_scanned"] = json!(total);
        let items: Vec<Value> = rows.into_iter().skip(offset).take(limit).collect();
        if !items.is_empty() && offset + items.len() < total {
            answer["next_offset"] = json!(offset + items.len());
        }
        answer["items"] = json!(items);
        Ok(answer)
    }

    pub fn count(&mut self, a: Args) -> Result<Value, Error> {
        let query = self.query(a)?;
        let by = match a.text("by").as_deref() {
            Some("sender") => Group::Sender,
            Some("domain") => Group::Domain,
            Some("recipient") => Group::Recipient,
            Some("folder") => Group::Folder,
            Some("month") => Group::Month,
            Some("year") => Group::Year,
            _ => return Err("`by` is sender, domain, recipient, folder, month or year".into()),
        };
        let timed = matches!(by, Group::Month | Group::Year);
        let offset = a.number("offset", 0)?;
        let limit = a
            .number("limit", if timed { 200 } else { 20 })?
            .clamp(1, 200);
        let zone = self.zone.clone();
        let (store, view, mut answer) = self.source(a)?;
        view.check(&query)?;
        describe(&mut answer, &query, view.headers_only, &zone);
        let counted = store.count(&query, by)?;
        tell_state(
            &mut answer,
            a,
            &counted.state,
            counted.changed,
            counted.undated,
        );
        let mut groups = counted.groups;
        // stable: equal ones stay in the order the store gave
        match a.text("sort").as_deref() {
            Some("total") => groups.sort_by_key(|g| std::cmp::Reverse(g.total)),
            Some("unread") => groups.sort_by_key(|g| std::cmp::Reverse(g.unread)),
            Some("last") => groups.sort_by_key(|g| std::cmp::Reverse(g.last)),
            _ => {}
        }
        answer["messages"] = json!(counted.total);
        if counted.looked_at > 0 {
            answer["looked_at"] = json!(counted.looked_at);
        }
        let total = groups.len();
        answer["total"] = json!(total);
        // senders, recipients and folder names are words of others
        let key = if timed { "groups" } else { "untrusted_groups" };
        let time = |t: Option<Instant>| t.map(|t| minute(t, &zone));
        let items: Vec<Value> = groups
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(|g| {
                json!({"key": g.key, "total": g.total, "unread": g.unread,
                    "answered": g.answered, "list": g.list,
                    "first": time(g.first), "last": time(g.last)})
            })
            .collect();
        if !items.is_empty() && offset + items.len() < total {
            answer["next_offset"] = json!(offset + items.len());
        }
        answer[key] = json!(items);
        Ok(answer)
    }

    pub fn show(&mut self, a: Args) -> Result<Value, Error> {
        let id = a
            .text("id")
            .ok_or("`id` is needed: the `id` of a row from `search`")?;
        let (offset, max) = (
            a.number("offset", 0)?,
            a.number("max", 4000)?.clamp(1, 20_000),
        );
        let zone = self.zone.clone();
        let (store, _, mut answer) = self.source(a)?;
        let folders = store.folders()?;
        let hit = store.get(&id)?;
        let text = store.full_text(&hit.handle)?;
        let m = &hit.message;
        let mut item = row(&hit, &folders, &zone);
        item["stable_id"] = json!(m.id.to_string());
        let other_from = m.from.get(1..).unwrap_or_default();
        if !other_from.is_empty() {
            item["untrusted"]["other_from"] =
                json!(other_from.iter().take(SHOWN).map(who).collect::<Vec<_>>());
            if other_from.len() > SHOWN {
                item["more_other_from"] = json!(other_from.len() - SHOWN);
            }
        }
        if let Some(mut text) = text {
            if a.flag("own_only") {
                let (own, quoted) = own_text(&text.text);
                text.text = own;
                if quoted > 0 {
                    item["quoted_lines_left_out"] = json!(quoted);
                }
            }
            let length = text.text.chars().count();
            let part: String = text.text.chars().skip(offset).take(max).collect();
            item["text_length"] = json!(length);
            let mut longest = length;
            if !text.hidden.is_empty() {
                let hidden = text.hidden.chars().count();
                longest = longest.max(hidden);
                item["hidden_text"] = json!(true);
                item["hidden_text_length"] = json!(hidden);
                item["untrusted"]["hidden_text"] = json!(
                    text.hidden
                        .chars()
                        .skip(offset)
                        .take(max)
                        .collect::<String>()
                );
            }
            if text.partly {
                item["text_partly"] =
                    json!("a script or style is never closed: what follows it was not read");
            }
            if offset + max < longest {
                item["next_offset"] = json!(offset + max);
            }
            if text.cut {
                item["text_cut"] = json!("the server gave only the beginning");
            }
            if text.garbled {
                item["text_garbled"] = json!("parts of the text could not be decoded");
            }
            item["untrusted"]["text"] = json!(part);
        }
        answer["message"] = item;
        Ok(answer)
    }

    pub fn thread(&mut self, a: Args) -> Result<Value, Error> {
        let (offset, limit) = (a.number("offset", 0)?, a.number("limit", 50)?.clamp(1, 100));
        let (max, own_only) = text_wanted(a)?;
        let zone = self.zone.clone();
        let (store, _, mut answer) = self.source(a)?;
        let folders = store.folders()?;
        let hits = match (a.text("id"), a.text("thread")) {
            (Some(id), None) => store.thread(&id)?,
            (None, Some(thread)) => store.thread_by_id(&thread)?,
            _ => {
                return Err(
                    "give either `id` (of a message) or `thread` (of a row from `search`)".into(),
                );
            }
        };
        answer["total"] = json!(hits.len());
        // pages go back from the latest message; each is oldest first
        let end = hits.len().saturating_sub(offset);
        let start = end.saturating_sub(limit);
        if start > 0 {
            answer["next_offset"] = json!(offset + (end - start));
        }
        let shown = &hits[start..end];
        let texts = if max > 0 {
            let handles: Vec<String> = shown.iter().map(|h| h.handle.clone()).collect();
            store.texts(&handles)?
        } else {
            vec![None; shown.len()]
        };
        let rows: Vec<Value> = shown
            .iter()
            .zip(texts)
            .map(|(h, text)| {
                let mut r = row(h, &folders, &zone);
                if let Some(text) = text {
                    add_text(&mut r, &text, max, own_only);
                }
                r
            })
            .collect();
        answer["items"] = json!(rows);
        Ok(answer)
    }
}

struct SourceConfigView {
    account: String,
    headers_only: bool,
    has_automatic: bool,
}

impl SourceConfigView {
    /// A filter the source cannot answer is refused: an answer that looks filtered and is not would mislead.
    fn check(&self, q: &Query) -> Result<(), String> {
        if self.headers_only && q.attachment {
            return Err(
                "this source holds headers only and knows nothing of attachments; give a server source in `source`".into(),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quotation_is_cut_only_where_there_is_one() {
        let asked = |t: &str| questions_in(t).questions;
        assert_eq!(
            asked("Yesterday my landlord wrote:\nthe rent goes up.\n\nCan you help me?"),
            ["Can you help me?"]
        );
        let reply = questions_in("On Monday Ada wrote:\n> Is it blue?\n> Sure?\n\nWhy blue?");
        assert_eq!(
            (reply.questions, reply.quoted),
            (vec!["Why blue?".to_owned()], 3)
        );
        let forwarded = questions_in("Look.\n---------- Forwarded message ---------\nWho are you?");
        assert_eq!((forwarded.questions.len(), forwarded.quoted), (0, 2));
        assert_eq!(asked("-----\nTea?"), ["----- Tea?"]);
    }

    #[test]
    fn brackets_and_quotes_may_follow_the_mark() {
        assert_eq!(
            questions_in("Send it (by Friday?) or say \"why?\" Thanks. Is it «so?»").questions,
            ["Send it (by Friday?)", "or say \"why?\"", "Is it «so?»"]
        );
    }

    #[test]
    fn marks_of_other_scripts_need_no_space() {
        let asked = |t: &str| questions_in(t).questions;
        assert_eq!(asked("你明天能来吗？谢谢。"), ["你明天能来吗？"]);
        assert_eq!(
            asked("好。真的吗？！「好吗？」再见"),
            ["真的吗？！", "「好吗？」"]
        );
        assert_eq!(asked("هل أنت قادم؟شكرا"), ["هل أنت قادم؟"]);
        for mark in ['︖', '﹖', '⁇', '⁈', '⁉'] {
            assert_eq!(asked(&format!("a{mark}b")), [format!("a{mark}")]);
        }
        assert_eq!(asked("Ok！Why？？ So．"), ["Why？？"]);
        for mark in [';', '\u{37e}'] {
            assert_eq!(
                asked(&format!("Θα έρθεις{mark} Ναι.")),
                [format!("Θα έρθεις{mark}")]
            );
            assert!(asked(&format!("We came{mark} we saw.")).is_empty());
        }
    }

    #[test]
    fn a_large_mail_of_blank_and_quoted_lines_is_read_in_one_pass() {
        let text = "On Monday Ada wrote:\n\n\n> old?\n\n\n\n\n\n\n\n\n\n\n\n\n".repeat(300_000)
            + &"\n".repeat(2_000_000)
            + "New?";
        assert!(text.len() > 10_000_000);
        let start = std::time::Instant::now();
        let asked = questions_in(&text);
        let taken = start.elapsed();
        println!("{} bytes in {taken:?}", text.len());
        assert_eq!(asked.questions, ["New?"]);
        // about a second in a test build; the limit allows for a busy machine
        assert!(taken.as_secs() < 20, "{taken:?}");
    }

    #[test]
    fn days_and_spans_are_days_of_the_zone() {
        let zone = TimeZone::get("Europe/Zurich").unwrap();
        let at = |t: &str, now: &str| {
            instant(t, Instant::parse(now).ok(), &zone, false)
                .unwrap()
                .to_string()
        };
        assert!(at("2026-05-01", "2026-05-20T00:00:00Z").starts_with("2026-04-30T22:00:00"));
        // across the change of the clock a day is not 24 hours
        assert!(at("1d", "2026-03-29T12:00:00Z").starts_with("2026-03-28T13:00:00"));
        // months and years by the calendar, and the forms that answers give out
        assert!(at("1m", "2026-03-31T10:00:00Z").starts_with("2026-02-28T11:00:00"));
        assert!(at("2y", "2026-03-01T12:00:00Z").starts_with("2024-03-01T12:00:00"));
        for same in [
            "2026-05-02T11:00+02:00",
            "2026-05-02T11:00+02:00[Europe/Zurich]",
            "2026-05-02T09:00Z",
        ] {
            assert!(at(same, "2026-05-20T00:00:00Z").starts_with("2026-05-02T09:00:00"));
        }
        let end = |t: &str| instant(t, None, &zone, true).unwrap().to_string();
        assert!(end("2026-05-01").starts_with("2026-05-01T22:00:00"));
        assert!(end("2026-05").starts_with("2026-05-31T22:00:00"));
        assert!(end("2026").starts_with("2026-12-31T23:00:00"));
    }

    #[test]
    fn a_day_as_before_holds_in_every_zone_and_accepts_lowercase_t() {
        let utc = TimeZone::UTC;
        for same in ["2026-05-02t11:00+02:00", "2026-05-02t09:00z"] {
            let parsed =
                instant(same, None, &utc, false).unwrap_or_else(|| panic!("should parse {same}"));
            assert!(parsed.to_string().starts_with("2026-05-02T09:00:00"));
        }
        let dates = [
            "2026-01-15",
            "2026-03-07",
            "2026-03-08",
            "2026-03-28",
            "2026-03-29",
            "2026-04-04",
            "2026-07-15",
            "2026-09-05",
            "2026-10-25",
            "2026-10-31",
            "2026-11-01",
            "2009-10-31",
            "2009-11-01",
            "2011-12-29",
            "2011-12-30",
        ];
        let mut zones: Vec<TimeZone> = jiff::tz::db()
            .available()
            .filter_map(|name| TimeZone::get(name.as_str()).ok())
            .collect();
        zones.push(TimeZone::UTC);
        for zone in &zones {
            let name = zone.iana_name().unwrap_or("UTC");
            for day_str in dates {
                let day: jiff::civil::Date = day_str.parse().unwrap();
                let start = instant(day_str, None, zone, false)
                    .unwrap_or_else(|| panic!("{name} {day_str} start"));
                let end = instant(day_str, None, zone, true)
                    .unwrap_or_else(|| panic!("{name} {day_str} end"));
                let local_date = |ms: i64| {
                    jiff::Timestamp::from_millisecond(ms)
                        .unwrap()
                        .to_zoned_datetime(zone.clone())
                        .date()
                };
                assert!(end.unix_ms() >= start.unix_ms(), "{name} {day_str}");
                if end.unix_ms() > start.unix_ms() {
                    assert!(
                        local_date(end.unix_ms() - 1) <= day,
                        "{name} {day_str}: end-1ms after day"
                    );
                    assert!(
                        local_date(start.unix_ms()) >= day,
                        "{name} {day_str}: start before day"
                    );
                }
                assert!(
                    local_date(end.unix_ms()) > day,
                    "{name} {day_str}: end not after day"
                );
                assert!(
                    local_date(start.unix_ms() - 1) < day,
                    "{name} {day_str}: start-1ms not before day"
                );
            }
        }
    }

    #[test]
    fn plain_text_cannot_steer_the_terminal() {
        assert_eq!(printable("a\u{1b}[31m\r\nb"), "a\\u001b[31m\\u000d\\u000ab");
    }

    #[test]
    fn output_holds_no_control_or_direction_characters() {
        let told = json!({"a": "x\u{7f}\u{9b}\u{202e}\u{2028}\u{2067}\u{1b}y"}).to_string();
        let out = printable(&told);
        assert!(
            out.chars().all(|c| c.is_ascii() && !c.is_ascii_control()),
            "{out}"
        );
        assert_eq!(
            serde_json::from_str::<Value>(&out).unwrap(),
            serde_json::from_str::<Value>(&told).unwrap()
        );
    }

    #[test]
    fn a_login_renewed_by_another_program_before_the_next_question_is_used_while_the_provider_is_away()
     {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::{TcpListener, TcpStream};
        use std::path::Path;
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        };

        #[derive(Default)]
        struct State {
            serial: u32,
            accepted: Vec<String>,
            refuse_once: bool,
            provider_down: bool,
            asked: u32,
            rejected: u32,
        }

        struct Fake {
            url: String,
            addr: std::net::SocketAddr,
            state: Arc<Mutex<State>>,
            stop: Arc<AtomicBool>,
            thread: Option<std::thread::JoinHandle<()>>,
        }

        impl Fake {
            fn start() -> Fake {
                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                let addr = listener.local_addr().unwrap();
                let url = format!("http://{addr}");
                let state = Arc::new(Mutex::new(State::default()));
                let stop = Arc::new(AtomicBool::new(false));
                let (shared, base, stopping) = (state.clone(), url.clone(), stop.clone());
                let thread = std::thread::spawn(move || {
                    for stream in listener.incoming() {
                        if stopping.load(Ordering::Relaxed) {
                            break;
                        }
                        let Ok(mut stream) = stream else { break };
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
                                    "content-length" => length = value.trim().parse().unwrap_or(0),
                                    _ => {}
                                }
                            }
                        }
                        let mut sent = vec![0; length];
                        let _ = read.read_exact(&mut sent);
                        let (status, body) = {
                            let mut st = shared.lock().unwrap();
                            match path.as_str() {
                                "/.well-known/openid-configuration" => (
                                    200,
                                    json!({
                                        "issuer": base,
                                        "device_authorization_endpoint": format!("{base}/device"),
                                        "token_endpoint": format!("{base}/token"),
                                        "revocation_endpoint": format!("{base}/revoke")
                                    }),
                                ),
                                "/device" => (
                                    200,
                                    json!({
                                        "device_code": "d",
                                        "user_code": "ABCD-EFGH",
                                        "verification_uri": format!("{base}/verify"),
                                        "expires_in": 60,
                                        "interval": 1
                                    }),
                                ),
                                "/token" => {
                                    st.asked += 1;
                                    if st.provider_down {
                                        (503, json!({"error": "temporarily_unavailable"}))
                                    } else {
                                        st.serial += 1;
                                        let token = format!("access-{}", st.serial);
                                        st.accepted.push(token.clone());
                                        (
                                            200,
                                            json!({
                                                "access_token": token,
                                                "token_type": "Bearer",
                                                "id_token": "x.eyJzdWIiOiJhIn0.x",
                                                "expires_in": 3600,
                                                "refresh_token": format!("refresh-{}", st.serial)
                                            }),
                                        )
                                    }
                                }
                                _ => {
                                    let valid =
                                        st.accepted.iter().any(|t| auth == format!("Bearer {t}"));
                                    if st.refuse_once || !valid {
                                        st.refuse_once = false;
                                        st.rejected += 1;
                                        (401, json!({}))
                                    } else if path == "/.well-known/jmap" {
                                        (
                                            200,
                                            json!({
                                                "capabilities": {
                                                    "urn:ietf:params:jmap:core": {},
                                                    "urn:ietf:params:jmap:mail": {}
                                                },
                                                "accounts": {
                                                    "a": {
                                                        "name": "someone@example.org",
                                                        "isPersonal": true,
                                                        "isReadOnly": false,
                                                        "accountCapabilities": {
                                                            "urn:ietf:params:jmap:mail": {}
                                                        }
                                                    }
                                                },
                                                "apiUrl": format!("{base}/api/"),
                                                "downloadUrl": format!("{base}/dl/"),
                                                "uploadUrl": format!("{base}/up/"),
                                                "state": "s"
                                            }),
                                        )
                                    } else {
                                        let calls = serde_json::from_slice::<Value>(&sent).unwrap();
                                        let answers: Vec<Value> = calls["methodCalls"]
                                            .as_array()
                                            .unwrap()
                                            .iter()
                                            .map(|call| {
                                                let name = call[0].as_str().unwrap();
                                                let list = if name == "Mailbox/get" {
                                                    vec![json!({
                                                        "id": "f",
                                                        "name": "Inbox",
                                                        "role": "inbox",
                                                        "parentId": null,
                                                        "totalEmails": 1,
                                                        "unreadEmails": 1
                                                    })]
                                                } else {
                                                    Vec::new()
                                                };
                                                json!([name, {
                                                    "accountId": "a",
                                                    "state": "s",
                                                    "list": list,
                                                    "notFound": []
                                                }, call[2]])
                                            })
                                            .collect();
                                        (
                                            200,
                                            json!({
                                                "methodResponses": answers,
                                                "sessionState": "s"
                                            }),
                                        )
                                    }
                                }
                            }
                        };
                        let body = body.to_string();
                        let _ = write!(
                            stream,
                            "HTTP/1.1 {status} X\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                            body.len()
                        );
                    }
                });
                Fake {
                    url,
                    addr,
                    state,
                    stop,
                    thread: Some(thread),
                }
            }
        }

        impl Drop for Fake {
            fn drop(&mut self) {
                self.stop.store(true, Ordering::Relaxed);
                let _ = TcpStream::connect(self.addr);
                if let Some(thread) = self.thread.take() {
                    let _ = thread.join();
                }
            }
        }

        struct TempDir(PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let make_mail = |url: &str, session: &Path| {
            Mail::new(
                vec![SourceConfig::Jmap {
                    name: "live".to_owned(),
                    url: url.to_owned(),
                    user: None,
                    password: None,
                    issuer: Some(url.to_owned()),
                    client: Some("a-client".to_owned()),
                    session: Some(session.to_path_buf()),
                    scopes: None,
                    account: "someone@example.org".to_owned(),
                }],
                None,
                TimeZone::UTC,
                None,
            )
        };

        let ask_folders = |mail: &mut Mail| crate::mcp::call(mail, "folders", Args(&json!({})));

        for case in ["open", "subsequent", "refusal"] {
            let fake = Fake::start();
            let dir = TempDir(
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("target/tmp")
                    .join(format!("concurrent-renew-{case}-{}", std::process::id())),
            );
            let _ = std::fs::remove_dir_all(&dir.0);
            std::fs::create_dir_all(&dir.0).unwrap();
            let session = dir.0.join("state/session.json");
            cmll::signin::SignIn::new(&fake.url, "a-client", &signin::SCOPES, &fake.url)
                .start(&session)
                .unwrap()
                .wait()
                .unwrap();

            let mut first = make_mail(&fake.url, &session);
            let mut other = make_mail(&fake.url, &session);
            let other_state = fake.state.clone();
            let renew_by_other = move || {
                other_state.lock().unwrap().refuse_once = true;
                let answer = ask_folders(&mut other).unwrap();
                assert!(answer.to_string().contains("Inbox"), "{answer}");
            };

            let old_token = match case {
                "open" => {
                    signin::on_after_login(renew_by_other);
                    let answer = ask_folders(&mut first).unwrap();
                    assert!(answer.to_string().contains("Inbox"), "{answer}");
                    "access-1"
                }
                "subsequent" => {
                    assert!(ask_folders(&mut first).is_ok());
                    signin::on_after_login(renew_by_other);
                    let answer = ask_folders(&mut first).unwrap();
                    assert!(answer.to_string().contains("Inbox"), "{answer}");
                    "access-1"
                }
                "refusal" => {
                    assert!(ask_folders(&mut first).is_ok());
                    fake.state.lock().unwrap().accepted.clear();
                    signin::on_after_login(move || {
                        signin::on_after_login(renew_by_other);
                    });
                    let answer = ask_folders(&mut first).unwrap();
                    assert!(answer.to_string().contains("Inbox"), "{answer}");
                    "access-2"
                }
                _ => unreachable!(),
            };

            // The old token expires while the provider is away; the newer token in the session
            // file stays valid and must answer the next question without calling the provider.
            let (asked, rejected) = {
                let mut st = fake.state.lock().unwrap();
                st.accepted.retain(|t| t != old_token);
                assert!(!st.accepted.is_empty());
                st.provider_down = true;
                (st.asked, st.rejected)
            };

            let answer = ask_folders(&mut first);
            assert!(
                answer
                    .as_ref()
                    .is_ok_and(|v| v.to_string().contains("Inbox")),
                "{case}: {answer:?}"
            );
            let st = fake.state.lock().unwrap();
            assert_eq!(st.asked, asked, "{case}: provider was asked");
            assert_eq!(st.rejected, rejected, "{case}: old token was sent");
        }
    }
}
