use std::io::{BufRead, BufReader};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};

use super::*;

fn table(rows: &'static [(i32, i32, i32, i32)]) -> impl Fn(i32) -> Option<ProcessIds> {
    move |pid| {
        rows.iter()
            .find(|row| row.0 == pid)
            .map(|&(pid, parent, group, session)| ProcessIds {
                pid,
                parent,
                group,
                session,
            })
    }
}

#[test]
fn socket_peer_is_this_process_and_user() {
    let (left, _right) = UnixStream::pair().expect("pair");
    assert_eq!(peer_euid(left.as_raw_fd()).expect("euid"), unsafe {
        libc::geteuid()
    });
    assert_eq!(
        peer_pid(left.as_raw_fd()).expect("pid"),
        std::process::id() as i32
    );
}

#[test]
fn invalid_descriptors_are_errors() {
    assert!(peer_euid(-1).is_err());
    assert!(peer_pid(-1).is_err());
}

#[test]
fn process_ids_describe_this_process() {
    let ids = process_ids(std::process::id() as i32).expect("self");
    assert_eq!(ids.parent, unsafe { libc::getppid() });
    assert_eq!(ids.group, unsafe { libc::getpgrp() });
    assert_eq!(process_ids(i32::MAX), None);
}

#[test]
fn a_direct_group_member_is_managed() {
    let lookup = table(&[(20, 10, 10, 10)]);
    assert_eq!(managed_group_of(20, &[10], lookup), Some(10));
}

#[test]
fn a_job_control_group_is_matched_by_its_session() {
    let lookup = table(&[(30, 20, 30, 10)]);
    assert_eq!(managed_group_of(30, &[10], lookup), Some(10));
}

#[test]
fn a_detached_child_is_matched_through_its_ancestors() {
    let lookup = table(&[(30, 20, 30, 30), (20, 1, 10, 10)]);
    assert_eq!(managed_group_of(30, &[10], lookup), Some(10));
}

#[test]
fn unrelated_processes_are_not_managed() {
    let rows = &[(30, 20, 30, 30), (20, 1, 20, 20)];
    assert_eq!(managed_group_of(30, &[10], table(rows)), None);
    assert_eq!(managed_group_of(30, &[], table(rows)), None);
    assert_eq!(managed_group_of(1, &[1], table(rows)), None);
}

#[test]
fn a_vanished_ancestor_and_a_parent_cycle_terminate() {
    assert_eq!(
        managed_group_of(30, &[10], table(&[(30, 20, 30, 30)])),
        None
    );
    let cycle = table(&[(30, 20, 30, 30), (20, 30, 20, 20)]);
    assert_eq!(managed_group_of(30, &[10], cycle), None);
}

#[test]
fn the_ancestor_walk_is_bounded() {
    let chain = |pid: i32| {
        Some(ProcessIds {
            pid,
            parent: pid - 1,
            group: pid,
            session: pid,
        })
    };
    let hops = MAX_ANCESTRY as i32;
    assert_eq!(
        managed_group_of(1000, &[1000 - hops as u32 + 1], chain),
        Some(1001 - hops as u32)
    );
    assert_eq!(managed_group_of(1000, &[1000 - hops as u32], chain), None);
}

struct ManagedTree {
    leader: Child,
    detached: i32,
}

impl Drop for ManagedTree {
    fn drop(&mut self) {
        unsafe { libc::kill(self.detached, libc::SIGKILL) };
        let _ = self.leader.kill();
        let _ = self.leader.wait();
    }
}

fn spawn_detached_grandchild() -> ManagedTree {
    let script = "use POSIX; $| = 1; my $c = fork(); \
        if (!$c) { my $g = fork(); if (!$g) { POSIX::setsid(); print \"$$\\n\"; sleep 60; exit } \
        waitpid($g, 0); exit } waitpid($c, 0);";
    let mut leader = Command::new("/usr/bin/perl")
        .args(["-e", script])
        .process_group(0)
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn leader");
    let mut line = String::new();
    BufReader::new(leader.stdout.take().expect("stdout"))
        .read_line(&mut line)
        .expect("read detached pid");
    ManagedTree {
        leader,
        detached: line.trim().parse().expect("detached pid"),
    }
}

#[test]
fn a_real_grandchild_in_a_new_session_maps_to_the_managed_group() {
    let tree = spawn_detached_grandchild();
    let managed = tree.leader.id();
    let ids = process_ids(tree.detached).expect("detached ids");
    assert_eq!((ids.group, ids.session), (tree.detached, tree.detached));
    assert_eq!(
        managed_group_of(tree.detached, &[managed], process_ids),
        Some(managed)
    );
    assert_eq!(
        managed_group_of(std::process::id() as i32, &[managed], process_ids),
        None
    );
}
