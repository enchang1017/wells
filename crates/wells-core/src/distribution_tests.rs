use super::*;

const GOOD: Verification = Verification {
    checksum_ok: true,
    signature_ok: true,
    publisher_verified: true,
};

fn candidate(version: &str, verified: Option<Verification>) -> ReleaseCandidate {
    ReleaseCandidate {
        version: version.to_owned(),
        build: None,
        verified,
    }
}

fn ctx(mode: UpdateMode, trigger: Trigger, candidate: Option<ReleaseCandidate>) -> UpdateContext {
    UpdateContext {
        mode,
        trigger,
        current_version: "1.2.3+aaaa".to_owned(),
        candidate,
        sessions_live: false,
        allow_rebuild: false,
    }
}

#[test]
fn background_manual_stays_without_inspecting_the_candidate() {
    let bad = Verification {
        checksum_ok: false,
        signature_ok: false,
        publisher_verified: false,
    };
    for item in [
        None,
        Some(candidate("9.0.0", Some(bad))),
        Some(candidate("nope", None)),
    ] {
        let plan = plan_update(&ctx(UpdateMode::Manual, Trigger::Background, item));
        assert_eq!(plan, UpdatePlan::Stay);
    }
}

#[test]
fn missing_candidate_stays_in_every_mode_and_trigger() {
    for mode in UpdateMode::ALL {
        for trigger in [Trigger::Background, Trigger::User] {
            assert_eq!(plan_update(&ctx(mode, trigger, None)), UpdatePlan::Stay);
        }
    }
}

#[test]
fn invalid_and_older_versions_are_refused() {
    let invalid = ["1.2", "1.2.3.4", "1.2.4-beta", "01.2.4", "", "  ", "v1.2.4"];
    for version in invalid {
        let plan = plan_update(&ctx(
            UpdateMode::Notify,
            Trigger::Background,
            Some(candidate(version, None)),
        ));
        assert_eq!(
            plan,
            UpdatePlan::Refuse(RefuseReason::InvalidVersion),
            "{version}"
        );
    }
    let older = plan_update(&ctx(
        UpdateMode::Automatic,
        Trigger::User,
        Some(candidate("1.2.2", Some(GOOD))),
    ));
    assert_eq!(older, UpdatePlan::Refuse(RefuseReason::Older));
}

#[test]
fn same_build_stays_and_a_rebuild_needs_an_explicit_request() {
    let mut same = candidate("1.2.3", Some(GOOD));
    same.build = Some("aaaa".to_owned());
    let plan = plan_update(&ctx(UpdateMode::Automatic, Trigger::User, Some(same)));
    assert_eq!(plan, UpdatePlan::Stay);

    let rebuild = candidate("1.2.3+bbbb", Some(GOOD));
    let background = ctx(
        UpdateMode::Automatic,
        Trigger::Background,
        Some(rebuild.clone()),
    );
    assert_eq!(plan_update(&background), UpdatePlan::Stay);
    let mut user = ctx(UpdateMode::Manual, Trigger::User, Some(rebuild));
    assert_eq!(plan_update(&user), UpdatePlan::Stay);
    user.allow_rebuild = true;
    assert_eq!(plan_update(&user), UpdatePlan::Apply);
}

#[test]
fn notify_announces_a_newer_release_even_while_busy() {
    let mut busy = ctx(
        UpdateMode::Notify,
        Trigger::Background,
        Some(candidate("1.2.10", None)),
    );
    busy.sessions_live = true;
    assert_eq!(plan_update(&busy), UpdatePlan::NotifyOnly);
}

#[test]
fn automatic_defers_while_sessions_run_then_verifies_then_applies() {
    let mut busy = ctx(
        UpdateMode::Automatic,
        Trigger::Background,
        Some(candidate("2.0.0", None)),
    );
    busy.sessions_live = true;
    assert_eq!(plan_update(&busy), UpdatePlan::DeferWhileBusy);
    busy.sessions_live = false;
    assert_eq!(plan_update(&busy), UpdatePlan::Verify);
    busy.candidate = Some(candidate("2.0.0", Some(GOOD)));
    assert_eq!(plan_update(&busy), UpdatePlan::Apply);
}

#[test]
fn automatic_only_notifies_for_an_unverified_publisher() {
    let adhoc = Verification {
        publisher_verified: false,
        ..GOOD
    };
    let plan = plan_update(&ctx(
        UpdateMode::Automatic,
        Trigger::Background,
        Some(candidate("1.3.0", Some(adhoc))),
    ));
    assert_eq!(plan, UpdatePlan::NotifyOnly);
}

#[test]
fn checksum_and_signature_failures_are_refused_for_users_and_automatic() {
    let cases = [
        (
            Verification {
                checksum_ok: false,
                ..GOOD
            },
            RefuseReason::Checksum,
        ),
        (
            Verification {
                signature_ok: false,
                ..GOOD
            },
            RefuseReason::Signature,
        ),
    ];
    for (check, reason) in cases {
        for (mode, trigger) in [
            (UpdateMode::Manual, Trigger::User),
            (UpdateMode::Automatic, Trigger::Background),
        ] {
            let plan = plan_update(&ctx(mode, trigger, Some(candidate("1.3.0", Some(check)))));
            assert_eq!(plan, UpdatePlan::Refuse(reason));
        }
    }
}

#[test]
fn a_user_apply_verifies_first_and_ignores_busy_sessions() {
    let mut user = ctx(
        UpdateMode::Manual,
        Trigger::User,
        Some(candidate("1.2.4", None)),
    );
    user.sessions_live = true;
    assert_eq!(plan_update(&user), UpdatePlan::Verify);
    user.candidate = Some(candidate("1.2.4", Some(GOOD)));
    assert_eq!(plan_update(&user), UpdatePlan::Apply);
}

#[test]
fn user_checks_are_consent_and_background_checks_need_the_switch_and_a_check_mode() {
    for mode in UpdateMode::ALL {
        for allow_network in [false, true] {
            assert!(may_contact_network(mode, allow_network, Trigger::User));
        }
        assert!(!may_contact_network(mode, false, Trigger::Background));
    }
    assert!(!may_contact_network(
        UpdateMode::Manual,
        true,
        Trigger::Background
    ));
    assert!(may_contact_network(
        UpdateMode::Notify,
        true,
        Trigger::Background
    ));
    assert!(may_contact_network(
        UpdateMode::Automatic,
        true,
        Trigger::Background
    ));
}

#[test]
fn a_user_installs_a_verified_ad_hoc_release_in_every_mode() {
    let adhoc = Verification {
        publisher_verified: false,
        ..GOOD
    };
    for mode in UpdateMode::ALL {
        let user = ctx(mode, Trigger::User, Some(candidate("1.3.0", Some(adhoc))));
        assert_eq!(plan_update(&user), UpdatePlan::Apply, "{mode:?}");
    }
    let notify = ctx(
        UpdateMode::Notify,
        Trigger::Background,
        Some(candidate("1.3.0", Some(adhoc))),
    );
    assert_eq!(plan_update(&notify), UpdatePlan::NotifyOnly);
}

#[test]
fn versions_split_build_metadata_and_compare_numerically() {
    assert_eq!(split_build("0.1.0+abc"), ("0.1.0", Some("abc")));
    assert_eq!(split_build(" 0.1.0+ "), ("0.1.0", None));
    assert_eq!(compare_release("1.9.0+a", "1.10.0", None), Freshness::Newer);
    assert_eq!(
        compare_release("1.9.0", "1.9.0", Some("b")),
        Freshness::SameBuild
    );
    assert_eq!(
        compare_release("1.9.0+a", "1.9.0", Some("b")),
        Freshness::Rebuild
    );
    assert_eq!(
        compare_release("1.9.0+a", "1.9.0+a", None),
        Freshness::SameBuild
    );
    assert_eq!(
        compare_release("garbage", "1.9.0", None),
        Freshness::Invalid
    );
}

#[test]
fn modes_parse_case_insensitively_and_default_to_notify() {
    assert_eq!(UpdateMode::default(), UpdateMode::Notify);
    assert_eq!(
        UpdateMode::parse(" Automatic "),
        Some(UpdateMode::Automatic)
    );
    assert_eq!(UpdateMode::parse("notify"), Some(UpdateMode::Notify));
    assert_eq!(UpdateMode::parse("sometimes"), None);
}
