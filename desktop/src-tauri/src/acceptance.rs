use crate::{git, vessel::read_regular_nofollow};
use serde::Deserialize;
use std::path::Path;

#[derive(Deserialize)]
struct Build {
    build_commit: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stamp {
    schema: u8,
    build_commit: String,
    manifest_sha256: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Acceptance {
    Current,
    Stale,
    Unavailable,
}

impl Acceptance {
    fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Stale => "stale",
            Self::Unavailable => "unavailable",
        }
    }
}

fn check(dir: &Path, manifest_sha256: &str) -> Option<Acceptance> {
    let build: Build = serde_json::from_str(&read_regular_nofollow(
        &dir.join("release-evidence.json"),
        64 * 1024,
        false,
    )?)
    .ok()?;
    let stamp: Stamp = serde_json::from_str(&read_regular_nofollow(
        &dir.join("acceptance.json"),
        1024,
        false,
    )?)
    .ok()?;
    if stamp.schema != 1
        || !git::sha(&build.build_commit)
        || !git::sha(&stamp.build_commit)
        || !sha256(manifest_sha256)
        || !sha256(&stamp.manifest_sha256)
    {
        return None;
    }
    Some(
        if stamp.build_commit == build.build_commit && stamp.manifest_sha256 == manifest_sha256 {
            Acceptance::Current
        } else {
            Acceptance::Stale
        },
    )
}

fn sha256(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn status(dir: &Path, manifest_sha256: &str) -> &'static str {
    check(dir, manifest_sha256)
        .unwrap_or(Acceptance::Unavailable)
        .as_str()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_the_computed_manifest_digest_and_the_build_commit() {
        let dir = tempfile::tempdir().unwrap();
        let commit = "a".repeat(40);
        let digest = "b".repeat(64);
        let stamp = dir.path().join("acceptance.json");
        let evidence = dir.path().join("release-evidence.json");
        std::fs::write(
            &evidence,
            serde_json::json!({"build_commit": commit}).to_string(),
        )
        .unwrap();
        std::fs::write(
            &stamp,
            serde_json::json!({
                "schema": 1, "build_commit": commit, "manifest_sha256": digest
            })
            .to_string(),
        )
        .unwrap();
        let status = |value: &str| status(dir.path(), value);
        assert_eq!(status(&digest), "current");
        assert_eq!(status(&"c".repeat(64)), "stale");
        std::fs::write(
            &evidence,
            serde_json::json!({"build_commit": "d".repeat(40)}).to_string(),
        )
        .unwrap();
        assert_eq!(status(&digest), "stale");
        std::fs::write(&stamp, "malformed").unwrap();
        assert_eq!(status(&digest), "unavailable");
    }
}
