//! Names of the audit log's entries. ERRORS.md lists them for translation.

/// Action, and what `detail` holds: JSON unless noted.
pub const ACTIONS: &[(&str, &str)] = &[
    ("setup", "First administrator created. Text: how."),
    (
        "login",
        "Text: `password`, `password, totp`, `password, recovery code` or `passkey`.",
    ),
    (
        "login_failed",
        "Text: `password`, `totp`, `recovery code` or `passkey: <error code>`.",
    ),
    ("logout", "Empty."),
    ("password_change", "Text: how many other sessions ended."),
    (
        "auth_reset",
        "Password and second factors reset on the host. Text.",
    ),
    ("reauth", "Text: how."),
    ("reauth_failed", "Text: which step."),
    ("totp_enable", "Text: how many other sessions ended."),
    ("totp_disable", "Text: how many other sessions ended."),
    ("recovery_codes_new", "Text: how many other sessions ended."),
    ("passkey_add", "Text: name and number."),
    ("passkey_rename", "Text: name and number."),
    ("passkey_delete", "Text: number."),
    ("recovery_key", "The recovery key was shown. Empty."),
    ("recording_play", "`id`, `started_at`."),
    ("recording_export", "`id`, `started_at`."),
    ("recording_verify", "`id`, `sha256_ok`."),
    ("recording_timestamp", "`id`, `queued`."),
    ("proof_export", "`id`."),
    ("digest_lookup", "`sha256`, `found`."),
    ("integrity_check", "Started by a user. `recordings`."),
    (
        "integrity_failure",
        "A recording differs from its digest. No user. `id`, `expected`, `found`.",
    ),
    ("passage_export", "The filter."),
    ("passage_update", "`id` and what changed."),
    ("passage_delete", "`id`."),
    ("person_create", "`id`."),
    ("person_register", "`id`."),
    ("person_update", "`id`, `name`, `note`: what changed."),
    ("person_merge", "`id`, `into_id`."),
    (
        "person_absorb",
        "Visitors merged automatically. `id`, `into_id`.",
    ),
    ("person_delete", "`id`."),
    ("person_labels", "`id`, `label_ids`."),
    ("face_add", "`id`, `person_id`."),
    ("face_delete", "`id`, `person_id`."),
    ("face_search", "`found`."),
    ("label_create", "The label."),
    ("label_update", "The label."),
    ("label_delete", "`id`."),
    (
        "settings_update",
        "Old and new value of each field changed.",
    ),
    ("camera_controls", "The values."),
    ("directory_create", "Text: path."),
    ("timestamp_test", "`url`, `ok`."),
    ("backup", "`name`, or `error`."),
    ("retention_pause", "Empty."),
    (
        "retention_resume",
        "What was past its retention: `recordings`, `passages`, `bytes`, `oldest_at`.",
    ),
    ("adopt", "Reinstalled with existing data. Text."),
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Reads the sources, since a name may be used where no test comes by.
    #[test]
    fn complete() {
        fn read(dir: &std::path::Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                if e.path().is_dir() {
                    read(&e.path(), out)
                } else {
                    out.push(std::fs::read_to_string(e.path()).unwrap())
                }
            }
        }
        let mut all = vec![];
        for d in ["/src", "/../cctv-store/src"] {
            read(
                std::path::Path::new(&format!("{}{d}", env!("CARGO_MANIFEST_DIR"))),
                &mut all,
            );
        }
        let mut used = BTreeSet::new();
        // rustfmt may break a call after "(" or ","; read it as one line.
        let all: Vec<String> = all
            .iter()
            .map(|t| {
                t.split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .replace("( ", "(")
            })
            .collect();
        for text in &all {
            for (mark, skip) in [
                ("action: \"", 0),
                (".audit(&u, ", 0),
                (".audit(u, ", 0),
                (".audit_as(", 2),
            ] {
                for (at, _) in text.match_indices(mark) {
                    let rest = &text[at + mark.len()..];
                    let rest = if mark.ends_with('"') {
                        rest
                    } else {
                        rest.splitn(skip + 1, ", ").last().unwrap()
                    };
                    let rest = rest.strip_prefix('"').unwrap_or(rest);
                    let name: String = rest
                        .chars()
                        .take_while(|c| c.is_ascii_lowercase() || *c == '_')
                        .collect();
                    if rest[name.len()..].starts_with('"') {
                        used.insert(name);
                    }
                }
            }
        }
        // Chosen or written elsewhere than in the call.
        used.extend(["auth_reset", "recording_play", "recording_export"].map(String::from));
        let listed: BTreeSet<String> = ACTIONS.iter().map(|a| a.0.to_owned()).collect();
        assert_eq!(listed.len(), ACTIONS.len());
        assert_eq!(used, listed);
    }
}
