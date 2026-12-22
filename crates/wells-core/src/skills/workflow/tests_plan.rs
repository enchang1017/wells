use std::path::{Path, PathBuf};

use wells_protocol::{AgentKind, TeamRole};

use super::*;
use crate::AgentRegistry;
use crate::skills::test_support::{Fixture, write};
use crate::skills::{
    Catalog, Scope, TrustRecord, TrustState, TrustStore, builtin::BUILTIN_SKILLS, scan_catalog,
};
use crate::templates::FirstMessageMode;

const SKILL: &str =
    "---\nname: triage\ndescription: Weekly triage\n---\n\n# Triage lead\n\nSort the queue.\n";
const WORKFLOW: &str = r#"{"schema":1,"title":"Weekly triage","recipe":"team.json","worktree":"team",
  "inputs":[{"name":"task","required":true},{"name":"area","default":"api"}]}"#;
const TEAM: &str = r#"{"name":"triage-{{slug}}",
  "lead":{"agent":"claude","name":"lead","task":"{{task}} in {{area}}"},
  "workers":[{"agent":"codex","name":"helper","template":"helper","task":"Help with {{area}}"},
             {"agent":"codex","name":"pinned","cwd":"/elsewhere","task":"x"}]}"#;

struct Ctx {
    fx: Fixture,
    repo: PathBuf,
    personal_templates: PathBuf,
    registry: AgentRegistry,
}

impl Ctx {
    fn new(label: &str) -> Self {
        let fx = Fixture::new(label);
        let repo = fx.root().join("repo");
        let personal_templates = fx.root().join("templates");
        std::fs::create_dir_all(&repo).expect("repo");
        Self {
            fx,
            repo,
            personal_templates,
            registry: AgentRegistry::builtin(),
        }
    }

    fn write_workflow(&self, dir: &Path, name: &str) {
        write(&dir.join("SKILL.md"), &SKILL.replace("triage", name));
        write(&dir.join("workflow.json"), WORKFLOW);
        write(&dir.join("team.json"), TEAM);
    }

    fn catalog(&self) -> Catalog {
        scan_catalog(&self.fx.env, Some(&self.repo))
    }

    fn plan_ctx(&self, folder: PathBuf) -> PlanContext<'_> {
        PlanContext {
            repo: &self.repo,
            personal_templates: Some(&self.personal_templates),
            registry: &self.registry,
            folder,
            issue: None,
        }
    }

    fn plan(
        &self,
        def: &WorkflowDef,
        inputs: &[(&str, &str)],
    ) -> Result<WorkflowPlan, WorkflowError> {
        let inputs: Inputs = inputs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        build_plan(def, &inputs, &self.plan_ctx(def.source.origin.clone()))
    }
}

fn personal_def(ctx: &Ctx) -> WorkflowDef {
    let dir = ctx.fx.env.personal_dir.join("triage");
    ctx.write_workflow(&dir, "triage");
    write(&dir.join("templates/helper.md"), "Workflow helper body.\n");
    find_workflow(&ctx.catalog(), &TrustStore::default(), "triage").expect("def")
}

#[test]
fn team_worktree_is_shared_by_members_without_their_own_cwd() {
    let ctx = Ctx::new("wf-team");
    let plan = ctx
        .plan(&personal_def(&ctx), &[("task", "Sort bugs")])
        .expect("plan");
    assert_eq!(plan.team, "triage-sort-bugs");
    let tree = plan.team_worktree.clone().expect("team worktree");
    assert_eq!(tree.folder, "wells-triage-sort-bugs");
    assert_eq!(tree.branch, "wells/triage-sort-bugs/team");
    assert_eq!(
        tree.path,
        ctx.repo.join(".worktrees/wells-triage-sort-bugs")
    );
    let lead = plan.lead.as_ref().expect("lead");
    assert_eq!(plan.member_cwd(lead), tree.path);
    assert_eq!(plan.member_cwd(&plan.workers[0]), tree.path);
    assert_eq!(
        plan.member_cwd(&plan.workers[1]),
        PathBuf::from("/elsewhere")
    );
    assert_eq!(lead.role, TeamRole::Lead);
    assert_eq!(plan.workers[0].role, TeamRole::Worker);
    assert_eq!(lead.labels["wells.workflow"], "triage");
}

#[test]
fn lead_message_carries_skill_inputs_team_folder_and_task() {
    let ctx = Ctx::new("wf-lead");
    let def = personal_def(&ctx);
    let plan = ctx
        .plan(&def, &[("task", "Sort bugs"), ("area", "web")])
        .expect("plan");
    let lead = plan.lead.as_ref().expect("lead");
    let message = lead.first_message.clone().expect("message");
    assert!(
        message.starts_with("# Triage lead\n\nSort the queue."),
        "{message}"
    );
    assert!(
        !message.contains("description: Weekly"),
        "frontmatter stripped"
    );
    for needle in [
        "## Inputs\n- area: web\n- task: Sort bugs",
        "## Team\nTeam: triage-sort-bugs\nWorkflow: triage (personal)",
        "(branch wells/triage-sort-bugs/team)",
        "- lead (you) `lead` (claude)",
        "- worker `helper` (codex)",
        "- worker `pinned` (codex) in /elsewhere",
        "## Task\nSort bugs in web",
    ] {
        assert!(message.contains(needle), "missing {needle:?} in\n{message}");
    }
    assert!(message.contains(&format!(
        "## Workflow folder\n{}",
        def.source.origin.display()
    )));
    let command = lead.command();
    assert_eq!(command.last(), Some(&message));
    assert_eq!(lead.mode, FirstMessageMode::Arg);
}

#[test]
fn worker_message_is_template_body_then_task() {
    let ctx = Ctx::new("wf-worker");
    let plan = ctx
        .plan(&personal_def(&ctx), &[("task", "x")])
        .expect("plan");
    let helper = &plan.workers[0];
    assert_eq!(
        helper.first_message.as_deref(),
        Some("Workflow helper body.\n\nHelp with api")
    );
    assert_eq!(helper.labels["wells.template"], "helper");
    assert_eq!(plan.workers[1].first_message.as_deref(), Some("x"));
}

#[test]
fn templates_resolve_workflow_then_project_then_personal() {
    let ctx = Ctx::new("wf-tpl");
    let dir = ctx.fx.env.personal_dir.join("triage");
    ctx.write_workflow(&dir, "triage");
    let def = || find_workflow(&ctx.catalog(), &TrustStore::default(), "triage").expect("def");
    let err = ctx
        .plan(&def(), &[("task", "x")])
        .expect_err("missing template");
    assert!(
        err.to_string().contains("template `helper` is not in"),
        "{err}"
    );

    write(&ctx.personal_templates.join("helper.md"), "Personal.\n");
    let plan = ctx.plan(&def(), &[("task", "x")]).expect("personal");
    assert!(
        plan.workers[0]
            .first_message
            .as_deref()
            .unwrap()
            .starts_with("Personal.")
    );

    write(
        &ctx.repo.join(".wells/templates/helper.md"),
        "---\nargs: [\"--fast\"]\n---\nProject.\n",
    );
    let plan = ctx.plan(&def(), &[("task", "x")]).expect("project");
    assert!(
        plan.workers[0]
            .first_message
            .as_deref()
            .unwrap()
            .starts_with("Project.")
    );
    assert_eq!(plan.workers[0].base_command, vec!["codex", "--fast"]);

    write(&dir.join("templates/helper.md"), "Workflow.\n");
    let plan = ctx.plan(&def(), &[("task", "x")]).expect("workflow");
    assert!(
        plan.workers[0]
            .first_message
            .as_deref()
            .unwrap()
            .starts_with("Workflow.")
    );
}

#[test]
fn substituted_recipe_is_validated_before_any_launch() {
    let ctx = Ctx::new("wf-validate");
    let dir = ctx.fx.env.personal_dir.join("blank");
    ctx.write_workflow(&dir, "blank");
    write(
        &dir.join("team.json"),
        r#"{"name":"{{area}}","lead":{"agent":"claude"}}"#,
    );
    write(
        &dir.join("workflow.json"),
        r#"{"schema":1,"title":"B","recipe":"team.json","inputs":[{"name":"area"}]}"#,
    );
    let def = find_workflow(&ctx.catalog(), &TrustStore::default(), "blank").expect("def");
    let err = ctx.plan(&def, &[]).expect_err("empty name");
    assert!(err.to_string().contains("must not be empty"), "{err}");
    write(
        &dir.join("team.json"),
        r#"{"name":"{{nope}}","lead":{"agent":"claude"}}"#,
    );
    let def = find_workflow(&ctx.catalog(), &TrustStore::default(), "blank").expect("def");
    let err = ctx.plan(&def, &[]).expect_err("unknown var");
    assert!(matches!(err, WorkflowError::Invalid(_)), "{err:?}");
    let err = ctx.plan(&def, &[("bad", "1")]).expect_err("usage");
    assert_eq!(err.exit_code(), 2);
}

#[test]
fn every_builtin_workflow_plans_with_defaults() {
    let ctx = Ctx::new("wf-builtin");
    let catalog = ctx.catalog();
    let required = [
        ("wells-parallel", "task", "Split the parser"),
        ("wells-write-review", "task", "Add retry"),
        ("wells-bug-hunt", "symptom", "Crash on save"),
        ("wells-issue-to-pr", "issue", "AB-12"),
    ];
    let workflows: Vec<_> = BUILTIN_SKILLS
        .iter()
        .filter(|s| s.name != "wells")
        .collect();
    assert_eq!(workflows.len(), required.len());
    for (name, input, value) in required {
        let def = find_workflow(&catalog, &TrustStore::default(), name).expect(name);
        assert_eq!(def.source.scope, Scope::Builtin);
        let plan = ctx.plan(&def, &[(input, value)]).expect(name);
        let lead = plan.lead.as_ref().expect("lead");
        let message = lead.first_message.as_deref().expect("message");
        assert!(message.contains(&format!("{input}: {value}")), "{name}");
        assert!(!message.contains("{{"), "{name} left a placeholder");
        assert!(!plan.title.is_empty());
        assert!(!message.contains("<team>"), "{name} left <team>");
    }
}

#[test]
fn parallel_lead_gets_concrete_team_branch_and_worker_agent() {
    let ctx = Ctx::new("wf-par");
    let def = find_workflow(&ctx.catalog(), &TrustStore::default(), "wells-parallel").expect("def");
    let plan = ctx
        .plan(
            &def,
            &[
                ("task", "Split the parser"),
                ("workers", "4"),
                ("worker_agent", "codex"),
            ],
        )
        .expect("plan");
    assert!(plan.workers.is_empty());
    let message = plan.lead.expect("lead").first_message.expect("message");
    assert!(
        message.contains("-b wells/parallel-split-the-parser/integration"),
        "{message}"
    );
    assert!(message.contains("--agent codex --worktree"), "{message}");
    assert!(message.contains("- workers: 4"));
    let err = ctx
        .plan(&def, &[("task", "x"), ("workers", "7")])
        .expect_err("max 6");
    assert_eq!(err.exit_code(), 2);
}

#[test]
fn write_review_plans_implementer_and_reviewer_in_one_worktree() {
    let ctx = Ctx::new("wf-wr");
    let def =
        find_workflow(&ctx.catalog(), &TrustStore::default(), "wells-write-review").expect("def");
    let plan = ctx
        .plan(
            &def,
            &[
                ("task", "Add retry to the webhook sender"),
                ("reviewer", "claude"),
            ],
        )
        .expect("plan");
    assert_eq!(plan.team, "write-review-add-retry-to-the-webhook");
    let lead = plan.lead.as_ref().expect("lead");
    assert_eq!(lead.agent, AgentKind::Claude);
    assert_eq!(plan.workers[0].agent, AgentKind::Claude);
    assert_eq!(plan.workers[0].name.as_deref(), Some("reviewer"));
    assert!(
        plan.workers[0]
            .first_message
            .as_deref()
            .unwrap()
            .contains("Stop after 3 rounds.")
    );
    assert_eq!(plan.member_cwd(lead), plan.member_cwd(&plan.workers[0]));
    assert!(
        lead.first_message
            .as_deref()
            .unwrap()
            .contains("# Write + review")
    );
    let err = ctx
        .plan(&def, &[("task", "x"), ("reviewer", "vim")])
        .expect_err("choice");
    assert_eq!(err.exit_code(), 2);
}

#[test]
fn issue_context_names_the_worktree_after_the_issue_branch() {
    let ctx = Ctx::new("wf-issue");
    let def =
        find_workflow(&ctx.catalog(), &TrustStore::default(), "wells-issue-to-pr").expect("def");
    let mut plan_ctx = ctx.plan_ctx(PathBuf::from("/wf"));
    plan_ctx.issue = Some(IssueContext {
        branch: "AB-12-fix-login".to_owned(),
        text: "Work on Jira issue AB-12: Fix login".to_owned(),
    });
    let inputs: Inputs = [("issue".to_owned(), "AB-12".to_owned())].into();
    let plan = build_plan(&def, &inputs, &plan_ctx).expect("plan");
    assert_eq!(plan.team, "AB-12");
    let tree = plan.team_worktree.expect("tree");
    assert_eq!(tree.folder, "AB-12-fix-login");
    assert_eq!(tree.branch, "AB-12-fix-login");
    let message = plan.lead.expect("lead").first_message.expect("message");
    assert!(message.contains("## Issue\nWork on Jira issue AB-12: Fix login"));
    assert!(message.contains("wells desktop run git.create_pr"));
    let err = build_plan(
        &def,
        &[("issue".to_owned(), "ab-1".to_owned())].into(),
        &plan_ctx,
    );
    assert_eq!(err.expect_err("pattern").exit_code(), 2);
}

#[test]
fn project_workflows_need_trust_and_cannot_shadow_builtins() {
    let ctx = Ctx::new("wf-trust");
    let project = ctx.repo.join(".wells/skills");
    ctx.write_workflow(&project.join("triage"), "triage");
    write(&project.join("triage/templates/helper.md"), "Help.\n");
    ctx.write_workflow(&project.join("wells-parallel"), "wells-parallel");
    let catalog = ctx.catalog();
    let err = find_workflow(&catalog, &TrustStore::default(), "triage").expect_err("untrusted");
    assert!(matches!(err, WorkflowError::Untrusted(_)), "{err:?}");
    assert!(
        err.to_string().contains("wells skill trust triage --sha"),
        "{err}"
    );
    assert_eq!(err.exit_code(), 1);

    let source = catalog
        .find("triage", Some(Scope::Project))
        .expect("source");
    let trusted = TrustStore::default().trusted(TrustRecord {
        repo_root: ctx.repo.clone(),
        name: "triage".to_owned(),
        tree_sha256: source.tree_sha256.clone(),
        trusted_at_ms: 1,
    });
    assert!(find_workflow(&catalog, &trusted, "triage").is_ok());

    let builtin = find_workflow(&catalog, &trusted, "wells-parallel").expect("builtin");
    assert_eq!(builtin.source.scope, Scope::Builtin);
    let entries = list_workflows(&catalog, &trusted);
    let shadow = entries
        .iter()
        .find(|e| e.source.name == "wells-parallel" && e.source.scope == Scope::Project)
        .expect("listed");
    assert!(!shadow.runnable());
    assert!(
        shadow
            .source
            .invalid
            .as_deref()
            .unwrap()
            .contains("reserved")
    );
    let listed = entries
        .iter()
        .find(|e| e.source.name == "triage")
        .expect("triage");
    assert_eq!(listed.trust, Some(TrustState::Trusted));
    assert_eq!(entries[0].source.scope, Scope::Builtin);
}

#[test]
fn plain_skills_and_unknown_names_are_not_workflows() {
    let ctx = Ctx::new("wf-missing");
    ctx.fx.personal("notes", "Notes");
    let catalog = ctx.catalog();
    for name in ["notes", "nope", "wells"] {
        let err = find_workflow(&catalog, &TrustStore::default(), name).expect_err(name);
        assert!(matches!(err, WorkflowError::NotFound(_)), "{name}: {err:?}");
    }
}

#[test]
fn missing_programs_are_reported_from_the_search_path() {
    let ctx = Ctx::new("wf-path");
    let plan = ctx
        .plan(&personal_def(&ctx), &[("task", "x")])
        .expect("plan");
    let bin = ctx.fx.root().join("bin");
    write(&bin.join("claude"), "#!/bin/sh\n");
    crate::skills::test_support::chmod(&bin.join("claude"), 0o755);
    write(&bin.join("codex"), "#!/bin/sh\n");
    assert_eq!(
        plan.missing_programs(&bin.display().to_string()),
        vec!["codex"]
    );
    assert!(find_program("", "claude").is_none());
    assert!(find_program("/nope", "/bin/sh").is_some());
}

#[test]
fn builtin_folder_is_materialized_once_under_state() {
    let ctx = Ctx::new("wf-folder");
    let def = find_workflow(&ctx.catalog(), &TrustStore::default(), "wells-bug-hunt").expect("def");
    let state = ctx.fx.root().join("state");
    let folder = materialize_folder(&def.source, &state).expect("folder");
    assert_eq!(folder, workflow_folder(&def.source, &state));
    assert!(folder.join("references/evidence-report.md").is_file());
    assert!(folder.join("templates/investigator.md").is_file());
    assert_eq!(
        materialize_folder(&def.source, &state).expect("again"),
        folder
    );
    let personal = personal_def(&ctx);
    assert_eq!(
        materialize_folder(&personal.source, &state).expect("p"),
        personal.source.origin
    );
}

#[test]
fn plain_recipe_members_use_project_or_personal_templates() {
    let ctx = Ctx::new("wf-recipe");
    let member: crate::team::TeamRecipeMember = serde_json::from_str(
        r#"{"agent":"codex","name":"r","template":"helper","task":"Check it"}"#,
    )
    .expect("member");
    let err = plan_recipe_member(&member, TeamRole::Worker, &ctx.repo, None, &ctx.registry)
        .expect_err("missing");
    assert!(err.contains("template `helper`"), "{err}");
    write(
        &ctx.personal_templates.join("helper.md"),
        "---\nlabels:\n  kind: review\n---\nReview.\n",
    );
    let planned = plan_recipe_member(
        &member,
        TeamRole::Worker,
        &ctx.repo,
        Some(&ctx.personal_templates),
        &ctx.registry,
    )
    .expect("planned");
    assert_eq!(
        planned.first_message.as_deref(),
        Some("Review.\n\nCheck it")
    );
    assert_eq!(planned.labels["kind"], "review");
    assert_eq!(
        planned.command().last().map(String::as_str),
        Some("Review.\n\nCheck it")
    );
    assert!(!planned.labels.contains_key("wells.workflow"));
    let plain: crate::team::TeamRecipeMember =
        serde_json::from_str(r#"{"agent":"codex","task":"Only a summary"}"#).expect("plain");
    let planned = plan_recipe_member(&plain, TeamRole::Worker, &ctx.repo, None, &ctx.registry)
        .expect("plain");
    assert_eq!(planned.first_message, None);
    assert_eq!(planned.command(), vec!["codex"]);
    assert!(planned.labels.is_empty());
}
