use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::error::CoreError;
use crate::osc_recovery::sha256_hex;

pub const TOKEN_BYTES: usize = 32;

pub fn generate_token() -> Result<String, CoreError> {
    let mut buf = [0u8; TOKEN_BYTES];
    File::open("/dev/urandom")?.read_exact(&mut buf)?;
    Ok(buf.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub fn token_digest(token: &str) -> String {
    sha256_hex(token.trim().as_bytes())
}

pub fn token_matches(token: &str, expected_digest: &str) -> bool {
    let actual = token_digest(token);
    actual.len() == expected_digest.len()
        && actual
            .bytes()
            .zip(expected_digest.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

pub fn canonical_dir(raw: &Path) -> Result<PathBuf, String> {
    if !raw.is_absolute() {
        return Err(format!("{} must be an absolute path", raw.display()));
    }
    let resolved = raw
        .canonicalize()
        .map_err(|err| format!("cannot resolve {}: {err}", raw.display()))?;
    if !resolved.is_dir() {
        return Err(format!("{} is not a directory", raw.display()));
    }
    Ok(resolved)
}

pub fn canonical_roots(raw: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    if raw.is_empty() {
        return Err("at least one root directory is required".to_owned());
    }
    let mut roots = raw
        .iter()
        .map(|path| canonical_dir(path))
        .collect::<Result<Vec<_>, _>>()?;
    if roots.iter().any(|root| root.parent().is_none()) {
        return Err("the filesystem root cannot be used as a collaborator root".to_owned());
    }
    roots.sort();
    roots.dedup();
    Ok(roots)
}

pub fn cwd_within_roots(cwd: &Path, roots: &[PathBuf]) -> Result<PathBuf, String> {
    let resolved = canonical_dir(cwd)?;
    if roots.iter().any(|root| resolved.starts_with(root)) {
        Ok(resolved)
    } else {
        Err(format!(
            "{} is outside the collaborator's registered roots",
            resolved.display()
        ))
    }
}

#[cfg(test)]
#[path = "tests_auth.rs"]
mod tests;
