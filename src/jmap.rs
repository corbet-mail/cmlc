//! JMAP transport over a `curl` subprocess. No secrets in argv or logs.

#![forbid(unsafe_code)]

use crate::plan::{Email, Mailbox};
use std::io::Write;
use std::process::{Command, Stdio};

const CORE: &str = "urn:ietf:params:jmap:core";
const MAIL: &str = "urn:ietf:params:jmap:mail";

/// Escape a value for a curl `-K` config double-quoted string.
fn cfg_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn run_curl_config(config: &str) -> Result<Vec<u8>, String> {
    let mut child = Command::new("curl")
        .args(["-sS", "--max-time", "120", "-K", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn curl failed: {e}"))?;
    child
        .stdin
        .as_mut()
        .ok_or("curl stdin unavailable".to_string())?
        .write_all(config.as_bytes())
        .map_err(|e| format!("curl stdin write failed: {e}"))?;
    let out = child
        .wait_with_output()
        .map_err(|e| format!("curl wait failed: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: String = err
            .chars()
            .rev()
            .take(300)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        return Err(format!("curl failed: {tail}"));
    }
    Ok(out.stdout)
}

fn curl_get(url: &str, uid: &str, password: &str) -> Result<Vec<u8>, String> {
    let config = format!(
        "user = \"{}\"\nurl = \"{}\"\n",
        cfg_escape(&format!("{uid}:{password}")),
        cfg_escape(url)
    );
    run_curl_config(&config)
}

fn curl_post(url: &str, uid: &str, password: &str, body: &str) -> Result<Vec<u8>, String> {
    let config = format!(
        "user = \"{}\"\nurl = \"{}\"\nheader = \"Content-Type: application/json\"\ndata = \"{}\"\n",
        cfg_escape(&format!("{uid}:{password}")),
        cfg_escape(url),
        cfg_escape(body)
    );
    run_curl_config(&config)
}

/// Read one sops-encrypted value without dumping the whole file.
pub fn sops_extract(file: &str, expr: &str) -> Result<String, String> {
    let out = Command::new("sops")
        .args(["-d", "--extract", expr, file])
        .output()
        .map_err(|e| format!("spawn sops failed: {e}"))?;
    if !out.status.success() {
        return Err("sops decrypt failed".to_string());
    }
    let s = String::from_utf8(out.stdout).map_err(|_| "sops output not utf-8".to_string())?;
    Ok(s.trim().to_string())
}

pub struct Session {
    pub account_id: String,
    pub download_tpl: String,
}

fn strip_base(jmap_url: &str) -> String {
    let t = jmap_url.trim().trim_end_matches('/');
    t.strip_suffix("/jmap")
        .unwrap_or(t)
        .trim_end_matches('/')
        .to_string()
}

pub fn login(base_url: &str, uid: &str, password: &str) -> Result<(Session, String), String> {
    let base = strip_base(base_url);
    let raw = curl_get(&format!("{base}/jmap/session"), uid, password)?;
    let v: serde_json::Value =
        serde_json::from_slice(&raw).map_err(|_| "bad session JSON".to_string())?;
    let account_id = v
        .pointer("/primaryAccounts/urn:ietf:params:jmap:mail")
        .and_then(|x| x.as_str())
        .ok_or("no primary mail account".to_string())?
        .to_string();
    let download_tpl = v
        .pointer("/downloadUrl")
        .and_then(|x| x.as_str())
        .ok_or("no downloadUrl".to_string())?
        .to_string();
    let api = format!("{base}/jmap/");
    Ok((
        Session {
            account_id,
            download_tpl,
        },
        api,
    ))
}

fn jmap_call(
    api: &str,
    uid: &str,
    password: &str,
    method: &str,
    params: serde_json::Value,
    call_id: &str,
) -> Result<serde_json::Value, String> {
    let body = serde_json::json!({
        "using": [CORE, MAIL],
        "methodCalls": [[method, params, call_id]],
    });
    let raw = curl_post(api, uid, password, &body.to_string())?;
    let v: serde_json::Value =
        serde_json::from_slice(&raw).map_err(|_| format!("bad {method} JSON"))?;
    v.pointer("/methodResponses/0/1")
        .cloned()
        .ok_or(format!("no response for {method}"))
}

fn str_of(v: &serde_json::Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string()
}

pub fn mailbox_get(
    api: &str,
    uid: &str,
    password: &str,
    account_id: &str,
) -> Result<Vec<Mailbox>, String> {
    let params = serde_json::json!({
        "accountId": account_id,
        "properties": ["id", "name", "role", "parentId", "totalEmails"],
    });
    let resp = jmap_call(api, uid, password, "Mailbox/get", params, "m")?;
    let list = resp
        .get("list")
        .and_then(|x| x.as_array())
        .ok_or("Mailbox/get: no list".to_string())?;
    let mut out = Vec::new();
    for m in list {
        out.push(Mailbox {
            id: str_of(m, "id"),
            name: str_of(m, "name"),
            role: m
                .get("role")
                .and_then(|x| x.as_str())
                .map(|s| s.to_string()),
            parent_id: m
                .get("parentId")
                .and_then(|x| x.as_str())
                .map(|s| s.to_string()),
            total_emails: m.get("totalEmails").and_then(|x| x.as_u64()).unwrap_or(0),
        });
    }
    Ok(out)
}

fn parse_emails(resp: &serde_json::Value) -> Vec<Email> {
    let mut out = Vec::new();
    let empty = Vec::new();
    let list = resp
        .get("list")
        .and_then(|x| x.as_array())
        .unwrap_or(&empty);
    for e in list {
        let mids: Vec<String> = e
            .get("mailboxIds")
            .and_then(|x| x.as_object())
            .map(|o| {
                let mut v: Vec<String> = o.keys().cloned().collect();
                v.sort();
                v
            })
            .unwrap_or_default();
        let mid = e
            .get("messageId")
            .and_then(|x| x.as_array())
            .and_then(|a| a.first())
            .and_then(|x| x.as_str())
            .map(|s| s.to_string());
        out.push(Email {
            id: str_of(e, "id"),
            message_id: mid,
            received_at: str_of(e, "receivedAt"),
            size: e.get("size").and_then(|x| x.as_u64()).unwrap_or(0),
            mailbox_ids: mids,
            blob_id: str_of(e, "blobId"),
        });
    }
    out
}

/// Fetch every email (id, messageId, receivedAt, size, mailboxIds, blobId).
pub fn email_all(
    api: &str,
    uid: &str,
    password: &str,
    account_id: &str,
) -> Result<Vec<Email>, String> {
    let mut all = Vec::new();
    let mut position: u64 = 0;
    loop {
        let q = serde_json::json!({
            "accountId": account_id,
            "sort": [{"property": "receivedAt", "isAscending": true}],
            "position": position,
            "limit": 200,
            "calculateTotal": true,
        });
        let qr = jmap_call(api, uid, password, "Email/query", q, "q")?;
        let ids: Vec<String> = qr
            .get("ids")
            .and_then(|x| x.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let total = qr.get("total").and_then(|x| x.as_u64()).unwrap_or(0);
        if ids.is_empty() {
            break;
        }
        let g = serde_json::json!({
            "accountId": account_id,
            "ids": ids,
            "properties": ["id", "messageId", "receivedAt", "size", "mailboxIds", "blobId"],
        });
        let gr = jmap_call(api, uid, password, "Email/get", g, "g")?;
        let mut page = parse_emails(&gr);
        all.append(&mut page);
        position += ids.len() as u64;
        if position >= total || ids.is_empty() {
            break;
        }
    }
    Ok(all)
}

/// Download one blob and return its SHA-256; blob bytes are dropped after.
pub fn blob_sha256(
    sess: &Session,
    uid: &str,
    password: &str,
    account_id: &str,
    blob_id: &str,
) -> Result<[u8; 32], String> {
    use sha2::{Digest, Sha256};
    let url = sess
        .download_tpl
        .replace("{accountId}", account_id)
        .replace("{blobId}", blob_id)
        .replace("{type}", "application%2Foctet-stream")
        .replace("{name}", "x");
    let bytes = curl_get(&url, uid, password)?;
    let mut h = Sha256::new();
    h.update(&bytes);
    Ok(h.finalize().into())
}

/// Email/set update for a batch of ids; returns (updated ids, notUpdated entries).
type SetOutcome = (Vec<String>, Vec<(String, String)>);

pub fn email_set(
    api: &str,
    uid: &str,
    password: &str,
    account_id: &str,
    update: &serde_json::Value,
    ids: &[String],
) -> Result<SetOutcome, String> {
    let mut upd = serde_json::Map::new();
    for id in ids {
        upd.insert(id.clone(), update.clone());
    }
    let params = serde_json::json!({"accountId": account_id, "update": upd});
    let resp = jmap_call(api, uid, password, "Email/set", params, "s")?;
    let updated: Vec<String> = resp
        .get("updated")
        .and_then(|x| x.as_object())
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default();
    let mut bad = Vec::new();
    if let Some(nu) = resp.get("notUpdated").and_then(|x| x.as_object()) {
        for (id, e) in nu {
            let t = e.get("type").and_then(|x| x.as_str()).unwrap_or("?");
            bad.push((id.clone(), t.to_string()));
        }
    }
    Ok((updated, bad))
}

/// Mailbox/set; used for archive role and shadow destroy. Returns notDestroyed detail.
pub fn mailbox_set(
    api: &str,
    uid: &str,
    password: &str,
    account_id: &str,
    update: Option<(&str, serde_json::Value)>,
    destroy: Option<&str>,
) -> Result<serde_json::Value, String> {
    let mut params = serde_json::json!({"accountId": account_id});
    if let Some((id, val)) = update {
        params["update"] = serde_json::json!({id: val});
    }
    if let Some(id) = destroy {
        params["destroy"] = serde_json::json!([id]);
    }
    jmap_call(api, uid, password, "Mailbox/set", params, "s")
}
