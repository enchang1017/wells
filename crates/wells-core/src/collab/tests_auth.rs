use std::fs;
use std::os::unix::fs::symlink;

use super::*;
use crate::statefile::test_support::TempDir;

#[test]
fn tokens_are_unique_hex_and_match_only_their_digest() {
    let first = generate_token().expect("token");
    let second = generate_token().expect("token");
    assert_eq!(first.len(), TOKEN_BYTES * 2);
    assert!(first.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_ne!(first, second);
    let digest = token_digest(&first);
    assert_ne!(digest, first);
    assert!(token_matches(&first, &digest));
    assert!(token_matches(&format!("{first}\n"), &digest));
    assert!(!token_matches(&second, &digest));
    assert!(!token_matches("", &digest));
    assert!(!token_matches(&first, ""));
}

#[test]
fn roots_are_canonical_sorted_and_deduplicated() {
    let dir = TempDir::new("collab-roots");
    let base = dir.path().canonicalize().expect("canonical");
    let (a, b) = (base.join("a"), base.join("b"));
    fs::create_dir_all(&a).expect("a");
    fs::create_dir_all(&b).expect("b");
    let roots = canonical_roots(&[b.clone(), a.clone(), base.join("b/../a")]).expect("roots");
    assert_eq!(roots, vec![a, b]);
}

#[test]
fn roots_reject_empty_relative_missing_file_and_filesystem_root() {
    let dir = TempDir::new("collab-roots-bad");
    let file = dir.path().join("file");
    fs::write(&file, "x").expect("file");
    assert!(canonical_roots(&[]).is_err());
    assert!(canonical_roots(&[PathBuf::from("relative")]).is_err());
    assert!(canonical_roots(&[dir.path().join("missing")]).is_err());
    assert!(canonical_roots(&[file]).is_err());
    assert!(canonical_roots(&[PathBuf::from("/")]).is_err());
}

#[test]
fn cwd_must_resolve_inside_a_root() {
    let dir = TempDir::new("collab-cwd");
    let base = dir.path().canonicalize().expect("canonical");
    for name in ["root/inner", "root-sibling", "outside"] {
        fs::create_dir_all(base.join(name)).expect("dir");
    }
    symlink(base.join("outside"), base.join("root/escape")).expect("symlink");
    let roots = vec![base.join("root")];

    assert_eq!(
        cwd_within_roots(&base.join("root"), &roots),
        Ok(base.join("root"))
    );
    assert_eq!(
        cwd_within_roots(&base.join("root/inner"), &roots),
        Ok(base.join("root/inner"))
    );
    for bad in [
        "root-sibling",
        "outside",
        "root/../outside",
        "root/escape",
        "root/missing",
    ] {
        assert!(cwd_within_roots(&base.join(bad), &roots).is_err(), "{bad}");
    }
}
