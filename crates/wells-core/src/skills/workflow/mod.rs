mod def;
mod inputs;
mod message;
mod plan;
mod spec;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_plan;

pub use def::{
    WorkflowDef, WorkflowEntry, WorkflowError, find_workflow, list_workflows, load_workflow,
    materialize_folder, strip_frontmatter, trust_state, workflow_folder,
};
pub use inputs::{
    Inputs, SLUG_MAX, parse_input_args, resolve_inputs, slug_for, slugify, substitute,
    substitute_str, with_slug,
};
pub use plan::{
    IssueContext, LABEL_WORKFLOW, PlanContext, PlannedMember, TeamWorktree, WorkflowPlan,
    build_plan, find_program, plan_recipe_member, resolve_template,
};
pub use spec::{
    InputSpec, Requirement, SLUG_VAR, WORKFLOW_SCHEMA, WorkflowSpec, WorktreeMode,
    parse_workflow_json,
};
