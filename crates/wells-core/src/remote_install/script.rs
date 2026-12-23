use serde::{Deserialize, Serialize};

use super::{InstallError, InstallMode, Transfer, is_safe_remote_bin};
use crate::machine::validate_remote_socket;

pub const INSTALL_DESTINATION: &str = "~/.local/bin/wells";
pub const RELATIVE_REMOTE_BIN: &str = ".local/bin/wells";

pub const REMOTE_PROBE_COMMAND: &str = concat!(
    "sh -c '",
    "printf \"WELLS-PLATFORM %s %s\\n\" \"$(uname -s)\" \"$(uname -m)\"; ",
    "printf \"WELLS-HOME %s\\n\" \"$HOME\"; ",
    "f=\"$HOME/.local/bin/wells\"; ",
    "if [ -f \"$f\" ]; then ",
    "printf \"WELLS-EXISTING %s\\n\" \"$(shasum -a 256 \"$f\" | cut -d \" \" -f 1)\"; fi; ",
    "exit 0'"
);

pub const REMOTE_INSTALL_COMMAND: &str = concat!(
    "sh -c '",
    "umask 022; ",
    "IFS=\" \" read -r tag ver want size mode body; ",
    "[ \"$tag\" = WELLS-INSTALL ] && [ \"$ver\" = 1 ] || exit 64; ",
    "p=\"$(uname -s) $(uname -m)\"; ",
    "[ \"$p\" = \"Darwin arm64\" ] || { printf \"%s\\n\" \"$p\" >&2; exit 70; }; ",
    "d=\"$HOME/.local/bin\"; f=\"$d/wells\"; t=\"$d/.wells-install.$$\"; e=\"$d/.wells-start.$$\"; ",
    "c() { rm -f \"$t\" \"$e\"; }; trap c EXIT; trap \"exit 1\" HUP INT TERM; ",
    "mkdir -p \"$d\" || exit 73; ",
    "if [ \"$body\" = upload ]; then ",
    ": > \"$t\" || exit 73; ",
    "cat > \"$t\" || exit 74; ",
    "n=$(wc -c < \"$t\" | tr -d \" \"); [ \"$n\" = \"$size\" ] || exit 75; ",
    "[ \"$(shasum -a 256 \"$t\" | cut -d \" \" -f 1)\" = \"$want\" ] || exit 76; ",
    "chmod 755 \"$t\" || exit 77; ",
    "xattr -d com.apple.quarantine \"$t\" 2>/dev/null; ",
    "mv -f \"$t\" \"$f\" || exit 77; ",
    "else [ \"$(shasum -a 256 \"$f\" | cut -d \" \" -f 1)\" = \"$want\" ] || exit 76; fi; ",
    "if [ \"$mode\" = restart ]; then \"$f\" server stop > /dev/null 2>&1; fi; ",
    "\"$f\" server start > /dev/null 2> \"$e\" || { cat \"$e\" >&2; exit 78; }; ",
    "printf \"WELLS-INSTALLED %s\\n\" \"$f\"; ",
    "printf \"WELLS-SOCKET %s\\n\" \"${WELLS_SOCKET:-/tmp/wells-$(id -u)/daemon.sock}\"; ",
    "exit 0'"
);

const PLATFORM_TAG: &str = "WELLS-PLATFORM ";
const HOME_TAG: &str = "WELLS-HOME ";
const EXISTING_TAG: &str = "WELLS-EXISTING ";
const INSTALLED_TAG: &str = "WELLS-INSTALLED ";
const SOCKET_TAG: &str = "WELLS-SOCKET ";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemotePlatform {
    pub os: String,
    pub arch: String,
}

impl RemotePlatform {
    pub fn is_supported(&self) -> bool {
        self.os == "Darwin" && self.arch == "arm64"
    }

    pub fn require_supported(&self) -> Result<(), InstallError> {
        if self.is_supported() {
            return Ok(());
        }
        Err(InstallError::UnsupportedPlatform {
            os: self.os.clone(),
            arch: self.arch.clone(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeReport {
    pub platform: RemotePlatform,
    pub home: String,
    pub existing_sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledPaths {
    pub remote_bin: String,
    pub remote_socket: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallHeader {
    pub sha256: String,
    pub size: u64,
    pub mode: InstallMode,
    pub transfer: Transfer,
}

pub fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

impl InstallHeader {
    pub fn encode(&self) -> Result<String, InstallError> {
        if !is_sha256_hex(&self.sha256) {
            return Err(InstallError::Malformed(
                "the checksum must be 64 lowercase hex digits".to_owned(),
            ));
        }
        Ok(format!(
            "WELLS-INSTALL 1 {} {} {} {}\n",
            self.sha256,
            self.size,
            self.mode.token(),
            self.transfer.token()
        ))
    }
}

fn tagged<'a>(stdout: &'a str, tag: &str) -> Option<&'a str> {
    stdout
        .lines()
        .find_map(|line| line.strip_prefix(tag))
        .map(str::trim_end)
}

pub fn parse_probe_output(stdout: &str) -> Result<ProbeReport, InstallError> {
    let platform = tagged(stdout, PLATFORM_TAG)
        .ok_or_else(|| InstallError::Malformed("missing platform line".to_owned()))?;
    let mut parts = platform.split_whitespace();
    let os = parts.next().unwrap_or_default().to_owned();
    let arch = parts.next().unwrap_or_default().to_owned();
    if os.is_empty() || arch.is_empty() || parts.next().is_some() {
        return Err(InstallError::Malformed(format!(
            "unrecognized platform `{platform}`"
        )));
    }
    let home = tagged(stdout, HOME_TAG)
        .filter(|home| home.starts_with('/'))
        .ok_or_else(|| InstallError::Malformed("missing home folder".to_owned()))?;
    let existing_sha256 = tagged(stdout, EXISTING_TAG)
        .map(str::trim)
        .filter(|sha| is_sha256_hex(sha))
        .map(str::to_owned);
    Ok(ProbeReport {
        platform: RemotePlatform { os, arch },
        home: home.to_owned(),
        existing_sha256,
    })
}

pub fn parse_install_output(stdout: &str) -> Result<InstalledPaths, InstallError> {
    let installed = tagged(stdout, INSTALLED_TAG)
        .ok_or_else(|| InstallError::Malformed("missing install confirmation".to_owned()))?;
    let socket = tagged(stdout, SOCKET_TAG)
        .ok_or_else(|| InstallError::Malformed("missing daemon socket".to_owned()))?;
    validate_remote_socket(socket)
        .map_err(|err| InstallError::Malformed(format!("bad daemon socket: {err}")))?;
    let remote_bin = if is_safe_remote_bin(installed) {
        installed.to_owned()
    } else {
        RELATIVE_REMOTE_BIN.to_owned()
    };
    Ok(InstalledPaths {
        remote_bin,
        remote_socket: socket.to_owned(),
    })
}
