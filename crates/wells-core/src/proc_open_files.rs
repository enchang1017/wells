//! Paths of the regular files a process group holds open, read through macOS libproc
//! (`PROC_PIDLISTFDS` + `PROC_PIDFDVNODEPATHINFO`) without signalling or attaching (ADR-0060).

use std::ffi::CStr;
use std::path::PathBuf;

const PROC_PGRP_ONLY: u32 = 2;
const PROC_PIDFDVNODEPATHINFO: libc::c_int = 2;
const MAX_GROUP_PIDS: usize = 256;
const MAX_FDS: usize = 4096;
const VNODE_INFO_BYTES: usize = 152;
const MAXPATHLEN: usize = 1024;

#[repr(C)]
struct ProcFileInfo {
    _openflags: u32,
    _status: u32,
    _offset: i64,
    _kind: i32,
    _guardflags: u32,
}

#[repr(C)]
struct VnodeFdInfoWithPath {
    _file: ProcFileInfo,
    _vnode: [u8; VNODE_INFO_BYTES],
    path: [libc::c_char; MAXPATHLEN],
}

fn byte_len<T>(items: &[T]) -> libc::c_int {
    libc::c_int::try_from(std::mem::size_of_val(items)).unwrap_or(libc::c_int::MAX)
}

fn returned_items<T>(bytes: libc::c_int, capacity: usize) -> Option<usize> {
    let count = usize::try_from(bytes).ok()? / std::mem::size_of::<T>();
    (bytes > 0 && count <= capacity).then_some(count)
}

#[must_use]
pub fn group_pids(pgid: u32) -> Vec<libc::pid_t> {
    if pgid == 0 || i32::try_from(pgid).is_err() {
        return Vec::new();
    }
    let mut pids = vec![libc::pid_t::default(); MAX_GROUP_PIDS];
    let bytes = unsafe {
        libc::proc_listpids(
            PROC_PGRP_ONLY,
            pgid,
            pids.as_mut_ptr().cast(),
            byte_len(&pids),
        )
    };
    let Some(count) = returned_items::<libc::pid_t>(bytes, pids.len()) else {
        return Vec::new();
    };
    pids.truncate(count);
    pids.retain(|pid| *pid > 0);
    pids
}

fn vnode_fds(pid: libc::pid_t) -> Vec<i32> {
    let mut fds: Vec<libc::proc_fdinfo> = Vec::with_capacity(MAX_FDS);
    let capacity_bytes =
        libc::c_int::try_from(MAX_FDS * std::mem::size_of::<libc::proc_fdinfo>()).unwrap_or(0);
    let bytes = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDLISTFDS,
            0,
            fds.as_mut_ptr().cast(),
            capacity_bytes,
        )
    };
    let Some(count) = returned_items::<libc::proc_fdinfo>(bytes, MAX_FDS) else {
        return Vec::new();
    };
    unsafe { fds.set_len(count) };
    fds.iter()
        .filter(|fd| i64::from(fd.proc_fdtype) == i64::from(libc::PROX_FDTYPE_VNODE))
        .map(|fd| fd.proc_fd)
        .collect()
}

fn fd_path(pid: libc::pid_t, fd: i32) -> Option<PathBuf> {
    let mut info: VnodeFdInfoWithPath = unsafe { std::mem::zeroed() };
    let size = libc::c_int::try_from(std::mem::size_of::<VnodeFdInfoWithPath>()).ok()?;
    let read = unsafe {
        libc::proc_pidfdinfo(
            pid,
            fd,
            PROC_PIDFDVNODEPATHINFO,
            (&raw mut info).cast(),
            size,
        )
    };
    if read != size {
        return None;
    }
    info.path[MAXPATHLEN - 1] = 0;
    let path = unsafe { CStr::from_ptr(info.path.as_ptr()) };
    let path = path.to_str().ok().filter(|path| !path.is_empty())?;
    Some(PathBuf::from(path))
}

#[must_use]
pub fn pid_open_files(pid: libc::pid_t) -> Vec<PathBuf> {
    vnode_fds(pid)
        .into_iter()
        .filter_map(|fd| fd_path(pid, fd))
        .collect()
}

#[must_use]
pub fn group_open_files(pgid: u32) -> Vec<PathBuf> {
    group_pids(pgid)
        .into_iter()
        .flat_map(pid_open_files)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vnode_path_info_matches_the_kernel_layout() {
        assert_eq!(std::mem::size_of::<ProcFileInfo>(), 24);
        assert_eq!(std::mem::size_of::<VnodeFdInfoWithPath>(), 1200);
    }

    #[test]
    fn lists_a_file_this_process_holds_open() {
        let sandbox = wells_test_harness::TestSandbox::new().expect("sandbox");
        let path = sandbox.root_dir().join("held.jsonl");
        let _file = std::fs::File::create(&path).expect("create");
        let real = std::fs::canonicalize(&path).expect("real path");
        let pid = libc::pid_t::try_from(std::process::id()).expect("pid");
        assert!(pid_open_files(pid).contains(&real));
    }

    #[test]
    fn invalid_groups_list_nothing() {
        assert!(group_pids(0).is_empty());
        assert!(group_pids(u32::MAX).is_empty());
        assert!(group_open_files(i32::MAX as u32).is_empty());
        assert!(pid_open_files(-1).is_empty());
    }
}
