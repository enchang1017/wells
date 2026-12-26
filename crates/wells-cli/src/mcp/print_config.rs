use std::path::Path;

use crate::hooks::shell_quote;

pub fn hermes_config(wells: &Path, id: &str, profile: Option<&str>, allow_mutate: bool) -> String {
    let profile = profile.map_or_else(String::new, |name| format!(" -p {}", shell_quote(name)));
    let (flag, mode) = if allow_mutate {
        (
            " --allow-mutate",
            "read and change: Hermes can also dispatch, message, acknowledge and close its own tasks",
        )
    } else {
        ("", "read-only: add --allow-mutate to also allow changes")
    };
    format!(
        "Suggested command (Wells does not run it or edit any Hermes file):\n\n  \
         hermes{profile} mcp add wells -- {} mcp serve --as {}{flag}\n\n\
         Mode: {mode}\n\
         Note: MCP cannot wake Hermes outside an active turn; use `wells collab bridge` for that hand-off.\n",
        shell_quote(&wells.to_string_lossy()),
        shell_quote(id),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prints_the_exact_read_only_command() {
        let text = hermes_config(Path::new("/opt/wells"), "friday", Some("developer"), false);
        assert!(text.contains(
            "\n  hermes -p developer mcp add wells -- /opt/wells mcp serve --as friday\n"
        ));
        assert!(text.contains("Mode: read-only"));
        assert!(text.contains("cannot wake Hermes"));
    }

    #[test]
    fn mutate_flag_and_missing_profile() {
        let text = hermes_config(Path::new("/opt/wells"), "friday", None, true);
        assert!(text.contains(
            "\n  hermes mcp add wells -- /opt/wells mcp serve --as friday --allow-mutate\n"
        ));
    }

    #[test]
    fn quotes_paths_and_profiles_for_the_shell() {
        let text = hermes_config(
            Path::new("/Users/a b/wells"),
            "friday",
            Some("x; rm -rf /"),
            false,
        );
        assert!(text.contains("-- '/Users/a b/wells' mcp serve"));
        assert!(text.contains("-p 'x; rm -rf /' mcp add"));
    }
}
