use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct RootLimit {
    roots: Vec<PathBuf>,
}

impl RootLimit {
    pub fn new(raw: &[PathBuf]) -> Result<Self, String> {
        let roots = raw
            .iter()
            .map(|root| canonical_dir(root).map_err(|reason| format!("--root {reason}")))
            .collect::<Result<_, _>>()?;
        Ok(Self { roots })
    }

    pub fn check(&self, cwd: &str) -> Result<PathBuf, String> {
        let path = Path::new(cwd);
        if !path.is_absolute() {
            return Err("cwd must be an absolute path".to_owned());
        }
        let resolved = canonical_dir(path).map_err(|reason| format!("cwd {reason}"))?;
        let allowed =
            self.roots.is_empty() || self.roots.iter().any(|root| resolved.starts_with(root));
        if !allowed {
            return Err(format!("cwd {cwd:?} is outside the --root limit"));
        }
        Ok(resolved)
    }
}

fn canonical_dir(path: &Path) -> Result<PathBuf, String> {
    let resolved = path
        .canonicalize()
        .map_err(|err| format!("{path:?} cannot be resolved: {err}"))?;
    if !resolved.is_dir() {
        return Err(format!("{path:?} is not a directory"));
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;
    use wells_test_harness::TestSandbox;

    fn text(path: &Path) -> &str {
        path.to_str().expect("UTF-8 path")
    }

    #[test]
    fn only_directories_under_a_root_are_accepted() {
        let sandbox = TestSandbox::new().expect("sandbox");
        let base = sandbox.root_dir();
        for dir in ["a/deep", "a-sibling", "b"] {
            fs::create_dir_all(base.join(dir)).expect("mkdir");
        }
        fs::write(base.join("a/file"), "").expect("write");
        symlink(base.join("b"), base.join("a/escape")).expect("symlink");
        let limit = RootLimit::new(&[base.join("a")]).expect("limit");

        assert!(limit.check(text(&base.join("a"))).is_ok());
        assert!(limit.check(text(&base.join("a/deep"))).is_ok());
        for rejected in [
            "b",
            "a-sibling",
            "a/../b",
            "a/escape",
            "a/file",
            "a/missing",
        ] {
            assert!(
                limit.check(text(&base.join(rejected))).is_err(),
                "{rejected}"
            );
        }
        assert!(limit.check("a").is_err());
        assert!(limit.check("").is_err());
    }

    #[test]
    fn no_root_leaves_the_limit_to_the_daemon() {
        let sandbox = TestSandbox::new().expect("sandbox");
        let resolved = RootLimit::default()
            .check(text(sandbox.root_dir()))
            .expect("allowed");
        assert_eq!(
            resolved,
            sandbox.root_dir().canonicalize().expect("canonical")
        );
    }

    #[test]
    fn unusable_roots_fail_at_startup() {
        assert!(RootLimit::new(&[PathBuf::from("/nonexistent-wells-root")]).is_err());
    }
}
