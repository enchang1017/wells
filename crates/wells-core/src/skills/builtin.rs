pub const WELLS_SKILL_NAME: &str = "wells";

pub const EMBEDDED_SKILL_MD: &str = include_str!("../../assets/skills/wells/SKILL.md");

pub type BuiltinFiles = &'static [(&'static str, &'static [u8])];

pub struct BuiltinSkill {
    pub name: &'static str,
    pub files: BuiltinFiles,
}

macro_rules! asset {
    ($skill:literal, $rel:literal) => {
        (
            $rel,
            include_bytes!(concat!("../../assets/skills/", $skill, "/", $rel)).as_slice(),
        )
    };
}

macro_rules! wells_text {
    ($rel:literal) => {
        (
            $rel,
            include_str!(concat!("../../assets/skills/wells/", $rel)),
        )
    };
}

pub const WELLS_SKILL_FILES: &[(&str, &str)] = &[
    ("SKILL.md", EMBEDDED_SKILL_MD),
    wells_text!("references/api.md"),
    wells_text!("references/external-callers.md"),
    wells_text!("references/layout-and-desktop.md"),
    wells_text!("references/recovery-and-cleanup.md"),
    wells_text!("references/teams-and-sub-agents.md"),
    wells_text!("references/workflows.md"),
];

pub const WELLS_FILES: BuiltinFiles = &[
    asset!("wells", "SKILL.md"),
    asset!("wells", "references/api.md"),
    asset!("wells", "references/external-callers.md"),
    asset!("wells", "references/layout-and-desktop.md"),
    asset!("wells", "references/recovery-and-cleanup.md"),
    asset!("wells", "references/teams-and-sub-agents.md"),
    asset!("wells", "references/workflows.md"),
];

pub const HERMES_REFERENCE: &str = "references/hermes.md";

pub const HERMES_EXTRA_FILES: BuiltinFiles = &[asset!("wells", "references/hermes.md")];

pub const PARALLEL_FILES: BuiltinFiles = &[
    asset!("wells-parallel", "SKILL.md"),
    asset!("wells-parallel", "team.json"),
    asset!("wells-parallel", "templates/worker.md"),
    asset!("wells-parallel", "workflow.json"),
];

pub const WRITE_REVIEW_FILES: BuiltinFiles = &[
    asset!("wells-write-review", "SKILL.md"),
    asset!("wells-write-review", "team.json"),
    asset!("wells-write-review", "templates/implementer.md"),
    asset!("wells-write-review", "templates/reviewer.md"),
    asset!("wells-write-review", "workflow.json"),
];

pub const BUG_HUNT_FILES: BuiltinFiles = &[
    asset!("wells-bug-hunt", "SKILL.md"),
    asset!("wells-bug-hunt", "references/evidence-report.md"),
    asset!("wells-bug-hunt", "team.json"),
    asset!("wells-bug-hunt", "templates/investigator.md"),
    asset!("wells-bug-hunt", "workflow.json"),
];

pub const ISSUE_TO_PR_FILES: BuiltinFiles = &[
    asset!("wells-issue-to-pr", "SKILL.md"),
    asset!("wells-issue-to-pr", "team.json"),
    asset!("wells-issue-to-pr", "workflow.json"),
];

pub const BUILTIN_SKILLS: &[BuiltinSkill] = &[
    BuiltinSkill {
        name: WELLS_SKILL_NAME,
        files: WELLS_FILES,
    },
    BuiltinSkill {
        name: "wells-bug-hunt",
        files: BUG_HUNT_FILES,
    },
    BuiltinSkill {
        name: "wells-issue-to-pr",
        files: ISSUE_TO_PR_FILES,
    },
    BuiltinSkill {
        name: "wells-parallel",
        files: PARALLEL_FILES,
    },
    BuiltinSkill {
        name: "wells-write-review",
        files: WRITE_REVIEW_FILES,
    },
];

pub const LEGACY_WELLS_SKILL_SHA256: &[&str] = &[
    "2a6b2fcec3ede96bd6a24a80ce652808540014a57645dc3926f7900bdda394f2",
    "2c9e1747f29d8bcece87b38fe967153bb7d5232e4b17bac5879b5133b41e8dc7",
    "36088f5e44d2fd14d5b5a05596880126c61c55eb545b9c795a539ee41c9a3797",
    "3786a5d1a2be878d16b4d09de7b04512fa61c621dc6a26a0167c9309fd7e0d01",
    "391c94b6d6c6e8c897eaa0f488f054f081ed93cdbb0f12848b599d4fe6755074",
    "472383ab281b3d5af0b9c5155b19c26200b6f12b1de4c02462bfc957c3bab810",
    "6b09ca4926ba586de794b2391d387334609202863e7e754f2445806b8dcdb3cf",
    "7f5da5e511a707d65dd89461cc4ad09ae4dd9cac23a6692bc6249c3d3b34aa78",
    "86f444eabd7cafb702916fffe787683454a977e468a367d14738ed436c692060",
    "98469eff0b520de40d6254610e1ccf8de58d40d82512a28f222b7625b76694a7",
    "a888e8a3ff63db8bc4c9e8cdea6e78e85de5053c3e9049a5d3e3088ead77d5ad",
    "b1ebf6715e04950d55b1bb36a3f60566361f31578d2219a7a843eec2301204ee",
    "ba71e79aa60b627c08e0e8cdc9dcfdfdfabd35f5b53474743268e7e48250f95e",
    "bd65a393b224c25cd56c7ae951d4a58d79e4330eb0c82f5c2de5ca0f4154ee64",
    "ec1e6ba684f411f888173e53e1d1675fa2ab30bc5e0e695eeb54d630465e1f66",
    "f7ec0ca73edcf99a6f16cb98e52c62824513577d8516b320d41e6c9b761ac1a4",
    "f974bc2b7a09bbc0483991e6d2bb83142d3c9775498b888614b0c194b6021c9a",
];

pub fn builtin(name: &str) -> Option<&'static BuiltinSkill> {
    BUILTIN_SKILLS.iter().find(|skill| skill.name == name)
}

pub fn builtin_file(name: &str, rel: &str) -> Option<&'static [u8]> {
    let extra: BuiltinFiles = if name == WELLS_SKILL_NAME {
        HERMES_EXTRA_FILES
    } else {
        &[]
    };
    builtin(name)?
        .files
        .iter()
        .chain(extra)
        .find(|(path, _)| *path == rel)
        .map(|(_, bytes)| *bytes)
}

pub fn is_legacy_wells_hash(sha256: &str) -> bool {
    LEGACY_WELLS_SKILL_SHA256.contains(&sha256)
}

pub fn wells_skill_text(rel: &str) -> Option<&'static str> {
    WELLS_SKILL_FILES
        .iter()
        .find(|(path, _)| *path == rel)
        .map(|(_, text)| *text)
}
