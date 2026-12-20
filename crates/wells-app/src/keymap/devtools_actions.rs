//! Dev Tools actions (F57, ADR-0044). All of them only read; enabling a source is the one switch
//! that lets Wells run `kubectl` or `docker` at all.

use super::{ActionContext, ActionParamSpec, NO_PARAMS, RawActionSpec, ShortcutAction};

const fn param(name: &'static str, description: &'static str, required: bool) -> ActionParamSpec {
    ActionParamSpec {
        name,
        kind: "string",
        description,
        required,
    }
}

const fn flag(name: &'static str, description: &'static str) -> ActionParamSpec {
    ActionParamSpec {
        name,
        kind: "bool",
        description,
        required: false,
    }
}

const PARAM_OPEN: &[ActionParamSpec] = &[param(
    "section",
    "kubernetes, local, resources or logs",
    false,
)];
const PARAM_ENABLE: &[ActionParamSpec] = &[
    param("source", "kubernetes or docker", true),
    flag("enabled", "false to turn the source off; defaults to true"),
];
const PARAM_SELECT: &[ActionParamSpec] = &[
    param(
        "context",
        "kubeconfig context, passed per call as --context",
        false,
    ),
    param("namespace", "Namespace to list", false),
];
const PARAM_LOGS: &[ActionParamSpec] = &[
    param("source", "wells, file, pod or container", true),
    param(
        "name",
        "Wells log file, log entry, pod or container id",
        false,
    ),
    param("container", "Container inside the pod", false),
    flag("follow", "true to keep re-reading the tail"),
    param("filter", "Only show lines containing this text", false),
];
const PARAM_DESCRIBE: &[ActionParamSpec] = &[
    param("kind", "pod, deployment, service or container", true),
    param("name", "Object name or container id", true),
];
const PARAM_LINK: &[ActionParamSpec] = &[
    param("name", "A link entry from devtools.json", false),
    ActionParamSpec {
        name: "port",
        kind: "int",
        description: "A listening localhost port to open as http://localhost:<port>",
        required: false,
    },
];
const PARAM_ADD: &[ActionParamSpec] = &[
    param("name", "Entry name", true),
    param("path", "Absolute path of a log file to tail", false),
    param(
        "url",
        "https:// link (http:// only for localhost) to open in the browser",
        false,
    ),
];
const PARAM_REMOVE: &[ActionParamSpec] = &[param("name", "Entry name", true)];

const fn spec(
    id: &'static str,
    action: ShortcutAction,
    title: &'static str,
    description: &'static str,
    params: &'static [ActionParamSpec],
) -> RawActionSpec {
    RawActionSpec {
        id,
        action,
        title,
        description,
        context: ActionContext::Global,
        params,
        default_chord: None,
        default_aliases: &[],
    }
}

pub(super) const DEVTOOLS_ACTION_SPECS: &[RawActionSpec] = &[
    RawActionSpec {
        default_chord: Some("cmd+shift+k"),
        ..spec(
            "devtools.open",
            ShortcutAction::DevToolsOpen,
            "Open Dev Tools",
            "Read-only cluster view, local services, resources, logs and traces",
            PARAM_OPEN,
        )
    },
    spec(
        "devtools.refresh",
        ShortcutAction::DevToolsRefresh,
        "Refresh Dev Tools",
        "Reload the visible Dev Tools section",
        NO_PARAMS,
    ),
    spec(
        "devtools.enable_source",
        ShortcutAction::DevToolsEnableSource,
        "Enable Dev Tools Source",
        "Let Wells run read-only kubectl or docker commands (off until enabled)",
        PARAM_ENABLE,
    ),
    spec(
        "devtools.select",
        ShortcutAction::DevToolsSelect,
        "Select Kubernetes Context or Namespace",
        "Pick the context and namespace to view; kubeconfig is never changed",
        PARAM_SELECT,
    ),
    spec(
        "devtools.logs",
        ShortcutAction::DevToolsLogs,
        "Show Logs",
        "Tail a Wells log, a log entry, a pod or a container (read-only, redacted)",
        PARAM_LOGS,
    ),
    spec(
        "devtools.describe",
        ShortcutAction::DevToolsDescribe,
        "Describe Object",
        "kubectl describe or docker inspect, with secrets and env values masked",
        PARAM_DESCRIBE,
    ),
    spec(
        "devtools.cancel",
        ShortcutAction::DevToolsCancel,
        "Cancel Dev Tools Loads",
        "Stop every running Dev Tools command",
        NO_PARAMS,
    ),
    spec(
        "devtools.open_link",
        ShortcutAction::DevToolsOpenLink,
        "Open Trace Link or Local Port",
        "Open a saved link or a localhost port in the browser",
        PARAM_LINK,
    ),
    spec(
        "devtools.add_entry",
        ShortcutAction::DevToolsAddEntry,
        "Add Log Entry",
        "Save a log file to tail or a trace/dashboard link in devtools.json",
        PARAM_ADD,
    ),
    spec(
        "devtools.remove_entry",
        ShortcutAction::DevToolsRemoveEntry,
        "Remove Log Entry",
        "Remove a log file or link from devtools.json",
        PARAM_REMOVE,
    ),
];
