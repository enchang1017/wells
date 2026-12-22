use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::SkillsEnv;
use crate::statefile::test_support::TempDir;

pub(super) struct Fixture {
    pub(super) dir: TempDir,
    pub(super) env: SkillsEnv,
}

impl Fixture {
    pub(super) fn new(label: &str) -> Self {
        let dir = TempDir::new(&format!("skills-{label}"));
        let root = dir.path().to_path_buf();
        let env = SkillsEnv {
            home: root.join("home"),
            personal_dir: root.join("config/skills"),
            config_path: root.join("config/skills.json"),
            state_dir: root.join("state/skills"),
        };
        fs::create_dir_all(&env.home).expect("home");
        Self { dir, env }
    }

    pub(super) fn root(&self) -> &Path {
        self.dir.path()
    }

    pub(super) fn personal(&self, name: &str, description: &str) -> PathBuf {
        let dir = self.env.personal_dir.join(name);
        write_skill(&dir, name, description);
        dir
    }
}

pub(super) fn skill_md(name: &str, description: &str) -> String {
    format!("---\nname: {name}\ndescription: {description}\n---\n\n# {name}\n\nBody.\n")
}

pub(super) fn write_skill(dir: &Path, name: &str, description: &str) {
    fs::create_dir_all(dir).expect("skill dir");
    fs::write(dir.join("SKILL.md"), skill_md(name, description)).expect("SKILL.md");
}

pub(super) fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, text).expect("write");
}

pub(super) fn chmod(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod");
}
