use std::path::PathBuf;
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn watch_git_head() {
    let Some(git_dir) = git(&["rev-parse", "--absolute-git-dir"]).map(PathBuf::from) else {
        return;
    };
    println!("cargo:rerun-if-changed={}", git_dir.join("HEAD").display());
    println!(
        "cargo:rerun-if-changed={}",
        git_dir.join("packed-refs").display()
    );
    if let Some(reference) = git(&["symbolic-ref", "-q", "HEAD"]) {
        println!(
            "cargo:rerun-if-changed={}",
            git_dir.join(reference).display()
        );
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=WELLS_BUILD_ID");
    watch_git_head();
    let build_id = std::env::var("WELLS_BUILD_ID")
        .ok()
        .filter(|id| !id.trim().is_empty())
        .or_else(|| git(&["rev-parse", "--short=10", "HEAD"]));
    let package = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let version = match build_id {
        Some(id) => format!("{package}+{}", id.trim()),
        None => package,
    };
    println!("cargo:rustc-env=WELLS_BINARY_VERSION={version}");
}
