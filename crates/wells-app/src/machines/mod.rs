#[cfg(test)]
pub mod fake;
pub mod folder_browser;
pub mod ops;
pub mod picker;
pub mod registry;
pub mod state;

pub use folder_browser::{FolderBrowser, ListRequest, last_segment};
pub use ops::{ListTarget, MachineEnv, MachineOps, SystemMachineOps, UnavailableOps};
pub use picker::{MachineChoice, build_choices, index_of_alias, unregistered_hosts};
pub use registry::AddMachineForm;
pub use state::{MachineState, Tone, WellsAction, ssh_command_hint};
