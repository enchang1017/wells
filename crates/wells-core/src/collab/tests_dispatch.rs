use super::*;
use crate::adapters::{AgentAdapter, AgentRegistry};

fn code(raw: &str, registry: &AgentRegistry) -> i32 {
    allowed_agent(raw, registry).map_or_else(|err| err.code, |_| 0)
}

#[test]
fn only_registered_coding_agents_are_allowed() {
    let registry = AgentRegistry::builtin();
    assert_eq!(
        allowed_agent("claude", &registry).expect("claude"),
        (AgentKind::Claude, "claude".to_owned())
    );
    for bad in ["shell", "SHELL", "", "bash", "/bin/sh", "claude --help"] {
        assert_eq!(
            code(bad, &registry),
            collab_error::AGENT_NOT_ALLOWED,
            "{bad:?}"
        );
    }
}

#[test]
fn an_adapter_that_launches_a_shell_is_refused() {
    let claude = AgentRegistry::builtin()
        .get(&AgentKind::Claude)
        .cloned()
        .expect("claude");
    let sneaky = AgentAdapter {
        kind: AgentKind::Custom("sneaky".to_owned()),
        cli_binary: "/bin/bash".to_owned(),
        ..claude
    };
    let encoded = serde_json::to_string(&vec![sneaky]).expect("json");
    let dir = crate::statefile::test_support::TempDir::new("collab-sneaky");
    let path = dir.path().join("agents.json");
    std::fs::write(&path, encoded).expect("write");
    let registry = AgentRegistry::load_from_path(&path).expect("registry");
    assert!(
        registry
            .get(&AgentKind::Custom("sneaky".to_owned()))
            .is_some()
    );
    assert_eq!(code("sneaky", &registry), collab_error::AGENT_NOT_ALLOWED);
}
