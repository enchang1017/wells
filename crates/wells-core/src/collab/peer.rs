use std::os::fd::RawFd;

const MAX_ANCESTRY: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessIds {
    pub pid: i32,
    pub parent: i32,
    pub group: i32,
    pub session: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeerIdentity {
    pub euid: u32,
    pub pid: i32,
}

impl PeerIdentity {
    pub fn of_socket(fd: RawFd) -> std::io::Result<Self> {
        Ok(Self {
            euid: peer_euid(fd)?,
            pid: peer_pid(fd)?,
        })
    }
}

pub fn peer_euid(fd: RawFd) -> std::io::Result<u32> {
    let mut uid: libc::uid_t = 0;
    let mut gid: libc::gid_t = 0;
    match unsafe { libc::getpeereid(fd, &mut uid, &mut gid) } {
        0 => Ok(uid),
        _ => Err(std::io::Error::last_os_error()),
    }
}

pub fn peer_pid(fd: RawFd) -> std::io::Result<i32> {
    let mut pid: libc::pid_t = 0;
    let mut len = size_of::<libc::pid_t>() as libc::socklen_t;
    let status = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&raw mut pid).cast(),
            &raw mut len,
        )
    };
    match status {
        0 if pid > 0 => Ok(pid),
        0 => Err(std::io::Error::other("peer pid is unavailable")),
        _ => Err(std::io::Error::last_os_error()),
    }
}

pub fn process_ids(pid: i32) -> Option<ProcessIds> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = libc::c_int::try_from(size_of::<libc::proc_bsdinfo>()).ok()?;
    let read =
        unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    if read != size {
        return None;
    }
    Some(ProcessIds {
        pid,
        parent: i32::try_from(info.pbi_ppid).ok()?,
        group: i32::try_from(info.pbi_pgid).ok()?,
        session: unsafe { libc::getsid(pid) },
    })
}

pub fn managed_group_of(
    pid: i32,
    managed: &[u32],
    lookup: impl Fn(i32) -> Option<ProcessIds>,
) -> Option<u32> {
    let find = |id: i32| {
        managed
            .iter()
            .copied()
            .find(|g| i32::try_from(*g) == Ok(id))
    };
    let mut current = pid;
    for _ in 0..MAX_ANCESTRY {
        if current <= 1 {
            return None;
        }
        let ids = lookup(current)?;
        if let Some(group) = find(ids.group).or_else(|| find(ids.session)) {
            return Some(group);
        }
        current = ids.parent;
    }
    None
}

#[cfg(test)]
#[path = "tests_peer.rs"]
mod tests;
