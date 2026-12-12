//! Pure planning: shadows, archive role, duplicate pairs, batching.
//! No I/O, no network; all inputs are caller-provided structs.

#![forbid(unsafe_code)]

/// Minimal mailbox view used for planning.
#[derive(Debug, Clone)]
pub struct Mailbox {
    pub id: String,
    pub name: String,
    pub role: Option<String>,
    pub parent_id: Option<String>,
    pub total_emails: u64,
}

/// Minimal email view used for duplicate detection.
#[derive(Debug, Clone)]
pub struct Email {
    pub id: String,
    pub message_id: Option<String>,
    pub received_at: String,
    pub size: u64,
    pub mailbox_ids: Vec<String>,
    pub blob_id: String,
}

/// A top-level role-less mailbox shadowing a real role mailbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shadow {
    pub shadow_id: String,
    pub shadow_name: String,
    pub shadow_count: u64,
    pub target_id: String,
    pub target_name: String,
}

/// Shadow name -> role it shadows.
const SHADOW_ROLES: [(&str, &str); 3] = [("Sent", "sent"), ("Junk", "junk"), ("Trash", "trash")];

/// Find shadows. Returns (shadows with a target, names with no target).
pub fn find_shadows(boxes: &[Mailbox]) -> (Vec<Shadow>, Vec<String>) {
    let mut shadows = Vec::new();
    let mut missing = Vec::new();
    for (name, role) in SHADOW_ROLES {
        let shadow = boxes
            .iter()
            .find(|m| m.name == name && m.role.as_deref().is_none() && m.parent_id.is_none());
        let Some(shadow) = shadow else { continue };
        match boxes.iter().find(|m| m.role.as_deref() == Some(role)) {
            Some(target) => shadows.push(Shadow {
                shadow_id: shadow.id.clone(),
                shadow_name: shadow.name.clone(),
                shadow_count: shadow.total_emails,
                target_id: target.id.clone(),
                target_name: target.name.clone(),
            }),
            None => missing.push(name.to_string()),
        }
    }
    (shadows, missing)
}

/// Archive decision for one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchivePlan {
    /// Nothing to do (role exists and no stray Archive, or no Archive at all).
    None,
    /// An `Archive` box should get role archive.
    SetRole { box_id: String, count: u64 },
    /// `Archive` is a stray shadow of an existing archive-role mailbox.
    Shadow {
        shadow_id: String,
        target_id: String,
        count: u64,
    },
}

pub fn archive_plan(boxes: &[Mailbox]) -> ArchivePlan {
    let plain = boxes
        .iter()
        .find(|m| m.name == "Archive" && m.role.as_deref().is_none() && m.parent_id.is_none());
    let role_box = boxes.iter().find(|m| m.role.as_deref() == Some("archive"));
    match (plain, role_box) {
        (Some(p), None) => ArchivePlan::SetRole {
            box_id: p.id.clone(),
            count: p.total_emails,
        },
        (Some(p), Some(r)) if p.id != r.id => ArchivePlan::Shadow {
            shadow_id: p.id.clone(),
            target_id: r.id.clone(),
            count: p.total_emails,
        },
        _ => ArchivePlan::None,
    }
}

/// One duplicate second copy; `keeper_id` is kept, `copy_id` is acted on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DupCopy {
    pub keeper_id: String,
    pub copy_id: String,
    pub copy_blob: String,
    pub keeper_blob: String,
    pub date: String,
}

fn date_of(received_at: &str) -> String {
    received_at.chars().take(10).collect()
}

/// Group emails into (message-id, mailbox set, size) buckets.
/// Keeper = earliest receivedAt, tie = smaller id; rest are copies.
pub fn duplicate_copies(emails: &[Email]) -> Vec<DupCopy> {
    use std::collections::BTreeMap;
    let mut groups: BTreeMap<(String, String, u64), Vec<&Email>> = BTreeMap::new();
    for e in emails {
        // Without a Message-ID the SHA-256 check alone decides whether two copies are identical.
        let mid = e.message_id.clone().unwrap_or_default();
        let mut mids = e.mailbox_ids.clone();
        mids.sort();
        groups
            .entry((mid, mids.join(","), e.size))
            .or_default()
            .push(e);
    }
    let mut out = Vec::new();
    for (_, mut g) in groups {
        if g.len() < 2 {
            continue;
        }
        g.sort_by(|a, b| {
            a.received_at
                .cmp(&b.received_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        let keeper = g[0];
        for copy in &g[1..] {
            out.push(DupCopy {
                keeper_id: keeper.id.clone(),
                copy_id: copy.id.clone(),
                copy_blob: copy.blob_id.clone(),
                keeper_blob: keeper.blob_id.clone(),
                date: date_of(&copy.received_at),
            });
        }
    }
    out.sort_by(|a, b| a.date.cmp(&b.date).then_with(|| a.copy_id.cmp(&b.copy_id)));
    out
}

/// Split ids into batches of at most `n`.
pub fn batches(ids: &[String], n: usize) -> Vec<Vec<String>> {
    ids.chunks(n.max(1)).map(|c| c.to_vec()).collect()
}

/// True when the planners find nothing left to do (idempotent second run).
pub fn is_clean(shadows: &[Shadow], archive: &ArchivePlan, dups: &[DupCopy]) -> bool {
    shadows.is_empty() && *archive == ArchivePlan::None && dups.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mb(id: &str, name: &str, role: Option<&str>, parent: Option<&str>, n: u64) -> Mailbox {
        Mailbox {
            id: id.into(),
            name: name.into(),
            role: role.map(|s| s.into()),
            parent_id: parent.map(|s| s.into()),
            total_emails: n,
        }
    }

    fn em(id: &str, mid: Option<&str>, date: &str, size: u64, boxes: &[&str]) -> Email {
        Email {
            id: id.into(),
            message_id: mid.map(|s| s.into()),
            received_at: date.into(),
            size,
            mailbox_ids: boxes.iter().map(|s| s.to_string()).collect(),
            blob_id: format!("b-{id}"),
        }
    }

    #[test]
    fn shadows_found_with_target() {
        let boxes = vec![
            mb("t1", "Sent", None, None, 84),
            mb("r1", "Sent Items", Some("sent"), None, 6),
            mb("t2", "Junk", None, None, 1),
            mb("r2", "Junk Mail", Some("junk"), None, 0),
        ];
        let (shadows, missing) = find_shadows(&boxes);
        assert_eq!(shadows.len(), 2);
        assert_eq!(shadows[0].target_name, "Sent Items");
        assert!(missing.is_empty());
    }

    #[test]
    fn shadow_without_target_reported() {
        let boxes = vec![mb("t1", "Trash", None, None, 3)];
        let (shadows, missing) = find_shadows(&boxes);
        assert!(shadows.is_empty());
        assert_eq!(missing, vec!["Trash".to_string()]);
    }

    #[test]
    fn nested_same_name_is_not_a_shadow() {
        let boxes = vec![
            mb("t1", "Sent", None, Some("parent"), 5),
            mb("r1", "Sent Items", Some("sent"), None, 1),
        ];
        let (shadows, _) = find_shadows(&boxes);
        assert!(shadows.is_empty());
    }

    #[test]
    fn archive_needs_role() {
        let boxes = vec![mb("a", "Archive", None, None, 5)];
        assert_eq!(
            archive_plan(&boxes),
            ArchivePlan::SetRole {
                box_id: "a".into(),
                count: 5
            }
        );
    }

    #[test]
    fn archive_already_set_is_none() {
        let boxes = vec![mb("a", "Archive", Some("archive"), None, 5)];
        assert_eq!(archive_plan(&boxes), ArchivePlan::None);
    }

    #[test]
    fn archive_shadow_when_role_elsewhere() {
        let boxes = vec![
            mb("a", "Archive", None, None, 2),
            mb("r", "All Mail", Some("archive"), None, 9),
        ];
        assert_eq!(
            archive_plan(&boxes),
            ArchivePlan::Shadow {
                shadow_id: "a".into(),
                target_id: "r".into(),
                count: 2
            }
        );
    }

    #[test]
    fn duplicates_group_and_tiebreak() {
        let emails = vec![
            em("id2", Some("<a@x>"), "2001-02-03T10:00:00Z", 100, &["m1"]),
            em("id1", Some("<a@x>"), "2001-02-03T10:00:00Z", 100, &["m1"]),
            em("id3", Some("<a@x>"), "2001-02-04T10:00:00Z", 100, &["m1"]),
            em("solo", Some("<b@x>"), "2001-02-03T10:00:00Z", 100, &["m1"]),
            em("nomid", None, "2001-02-03T10:00:00Z", 100, &["m1"]),
            em(
                "otherbox",
                Some("<a@x>"),
                "2001-02-04T10:00:00Z",
                100,
                &["m2"],
            ),
            em(
                "othersize",
                Some("<a@x>"),
                "2001-02-04T10:00:00Z",
                101,
                &["m1"],
            ),
        ];
        let dups = duplicate_copies(&emails);
        // id1 keeper (tie broken by smaller id), id2+id3 copies; others differ.
        assert_eq!(dups.len(), 2);
        assert_eq!(dups[0].keeper_id, "id1");
        assert_eq!(dups[0].copy_id, "id2");
        assert_eq!(dups[1].copy_id, "id3");
    }

    #[test]
    fn batching_250() {
        let ids: Vec<String> = (0..250).map(|i| format!("id{i}")).collect();
        let b = batches(&ids, 100);
        assert_eq!(b.len(), 3);
        assert_eq!((b[0].len(), b[1].len(), b[2].len()), (100, 100, 50));
    }

    #[test]
    fn clean_plan_is_empty() {
        let boxes = vec![
            mb("r1", "Sent Items", Some("sent"), None, 0),
            mb("r2", "Archive", Some("archive"), None, 0),
        ];
        let emails = vec![em("a", Some("<a@x>"), "2001-02-03T10:00:00Z", 100, &["r1"])];
        let (shadows, missing) = find_shadows(&boxes);
        let archive = archive_plan(&boxes);
        let dups = duplicate_copies(&emails);
        assert!(missing.is_empty());
        assert!(is_clean(&shadows, &archive, &dups));
        // And a dirty plan is not clean.
        let dirty = vec![DupCopy {
            keeper_id: "a".into(),
            copy_id: "b".into(),
            copy_blob: "b-b".into(),
            keeper_blob: "b-a".into(),
            date: "2001-02-03".into(),
        }];
        assert!(!is_clean(&shadows, &archive, &dirty));
    }
}
