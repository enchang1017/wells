use wells_core::dir_listing::DirListing;

use super::*;

fn listing(dir: &str, names: &[&str]) -> Result<DirListing, String> {
    Ok(DirListing {
        dir: dir.to_owned(),
        entries: names.iter().map(|n| (*n).to_owned()).collect(),
        truncated: false,
    })
}

fn loaded(home: Option<&str>, input: &str, dir: &str, names: &[&str]) -> FolderBrowser {
    let mut browser = FolderBrowser::with_home(home.map(str::to_owned));
    let wanted = browser.needs_request(input).expect("needs a listing");
    let request = browser.begin(wanted);
    assert!(browser.apply(&request, listing(dir, names)));
    browser
}

#[test]
fn split_input_separates_folder_from_typed_prefix() {
    assert_eq!(split_input(""), Some((String::new(), String::new())));
    assert_eq!(split_input("~"), Some(("~/".into(), String::new())));
    assert_eq!(split_input("~/De"), Some(("~/".into(), "De".into())));
    assert_eq!(split_input("/srv/ap"), Some(("/srv/".into(), "ap".into())));
    assert_eq!(split_input("/"), Some(("/".into(), String::new())));
    assert_eq!(split_input("relative/x"), None);
    assert_eq!(split_input("word"), None);
}

#[test]
fn wanted_dir_expands_home_and_drops_trailing_slashes() {
    let known = FolderBrowser::with_home(Some("/home/dev/".into()));
    assert_eq!(known.wanted_dir("~/").as_deref(), Some("/home/dev"));
    assert_eq!(
        known.wanted_dir("~/src/w").as_deref(),
        Some("/home/dev/src")
    );
    assert_eq!(known.wanted_dir("").as_deref(), Some("/home/dev"));
    assert_eq!(known.wanted_dir("/srv/app/").as_deref(), Some("/srv/app"));
    assert_eq!(known.wanted_dir("/").as_deref(), Some("/"));
    assert_eq!(known.wanted_dir("oops"), None);
    let unknown = FolderBrowser::default();
    assert_eq!(unknown.wanted_dir("~/src/").as_deref(), Some(""));
}

#[test]
fn only_a_new_parent_folder_needs_a_listing() {
    let mut browser = FolderBrowser::with_home(Some("/h".into()));
    let request = browser.begin(browser.needs_request("/srv/").expect("first"));
    assert_eq!(browser.needs_request("/srv/a"), None, "in flight");
    assert!(browser.is_loading("/srv/a"));
    assert!(browser.apply(&request, listing("/srv", &["app", "api"])));
    assert_eq!(browser.needs_request("/srv/ap"), None, "same parent");
    assert_eq!(
        browser.needs_request("/srv/app/").as_deref(),
        Some("/srv/app")
    );
}

#[test]
fn stale_results_are_dropped() {
    let mut browser = FolderBrowser::default();
    let old = browser.begin("/a".into());
    let new = browser.begin("/b".into());
    assert!(!browser.apply(&old, listing("/a", &["x"])));
    assert!(browser.visible("/a/").is_empty());
    assert!(browser.apply(&new, listing("/b", &["y"])));
    assert_eq!(browser.visible("/b/"), ["y"]);
}

#[test]
fn reset_invalidates_requests_already_in_flight() {
    let mut browser = FolderBrowser::default();
    let request = browser.begin("/a".into());
    browser.reset(Some("/other".into()));
    assert!(!browser.apply(&request, listing("/a", &["x"])));
    assert_eq!(browser.home(), Some("/other"));
}

#[test]
fn home_listing_teaches_the_home_folder() {
    let browser = loaded(None, "~/", "/home/dev", &["src", ".ssh"]);
    assert_eq!(browser.home(), Some("/home/dev"));
    assert_eq!(browser.visible("~/"), ["src"]);
    assert_eq!(browser.needs_request("~/"), None);
    assert_eq!(
        browser.needs_request("~/src/").as_deref(),
        Some("/home/dev/src")
    );
}

#[test]
fn visible_filters_by_prefix_without_case_and_hides_dotfiles() {
    let browser = loaded(None, "/x/", "/x", &[".cache", "Alpha", "apps", "beta"]);
    assert_eq!(browser.visible("/x/"), ["Alpha", "apps", "beta"]);
    assert_eq!(browser.visible("/x/A"), ["Alpha", "apps"]);
    assert_eq!(browser.visible("/x/.c"), [".cache"]);
    assert!(browser.visible("/x/zz").is_empty());
    assert!(browser.visible("/y/").is_empty(), "other folder");
}

#[test]
fn arrows_wrap_and_enter_descends_into_the_highlighted_folder() {
    let mut browser = loaded(None, "/x/", "/x", &["a", "b", "c"]);
    browser.move_highlight("/x/", false);
    assert_eq!(browser.highlight, Some(2));
    browser.move_highlight("/x/", true);
    assert_eq!(browser.highlight, Some(0));
    browser.move_highlight("/x/", true);
    assert_eq!(browser.enter_target("/x/").as_deref(), Some("/x/b/"));
    let mut empty = FolderBrowser::default();
    empty.move_highlight("/x/", true);
    assert_eq!(empty.highlight, None);
    assert_eq!(empty.enter_target("/x/"), None);
}

#[test]
fn tab_completes_unique_then_shared_prefix() {
    let browser = loaded(None, "/x/", "/x", &["wells-app", "wells-core", "zeta"]);
    assert_eq!(browser.complete("/x/z").as_deref(), Some("/x/zeta/"));
    assert_eq!(browser.complete("/x/w").as_deref(), Some("/x/wells-"));
    assert_eq!(browser.complete("/x/wells-"), None);
    assert_eq!(browser.complete("/x/"), None);
}

#[test]
fn completion_keeps_the_tilde_form() {
    let browser = loaded(None, "~/", "/home/dev", &["src"]);
    assert_eq!(browser.complete("~/s").as_deref(), Some("~/src/"));
    assert_eq!(browser.path_of("", 0).as_deref(), Some("~/src/"));
}

#[test]
fn backspace_at_a_segment_start_goes_up_one_folder() {
    let browser = FolderBrowser::with_home(Some("/home/dev".into()));
    assert_eq!(browser.go_up("/srv/app/").as_deref(), Some("/srv/"));
    assert_eq!(browser.go_up("/srv/").as_deref(), Some("/"));
    assert_eq!(browser.go_up("/"), None);
    assert_eq!(browser.go_up("/srv/ap"), None, "mid-segment edits text");
    assert_eq!(browser.go_up("~/src/").as_deref(), Some("~/"));
    assert_eq!(browser.go_up("~/").as_deref(), Some("/home/"));
    assert_eq!(FolderBrowser::default().go_up("~/"), None);
}

#[test]
fn resolved_folder_expands_home_and_trims() {
    let browser = FolderBrowser::with_home(Some("/home/dev".into()));
    assert_eq!(browser.resolved_folder("~/src/"), "/home/dev/src");
    assert_eq!(browser.resolved_folder("~"), "/home/dev");
    assert_eq!(browser.resolved_folder(" /srv/app/ "), "/srv/app");
    assert_eq!(browser.resolved_folder("/"), "/");
    assert_eq!(FolderBrowser::default().resolved_folder("~/x/"), "~/x");
}

#[test]
fn errors_belong_to_the_folder_that_failed() {
    let mut browser = FolderBrowser::default();
    let request = browser.begin("/nope".into());
    assert!(browser.apply(&request, Err("Cannot open /nope".into())));
    assert_eq!(browser.error("/nope/"), Some("Cannot open /nope"));
    assert_eq!(browser.error("/other/"), None);
    assert!(!browser.is_loading("/nope/"));
}

#[test]
fn last_segment_names_the_space() {
    assert_eq!(last_segment("/srv/app/").as_deref(), Some("app"));
    assert_eq!(last_segment("~/Dev/wells").as_deref(), Some("wells"));
    assert_eq!(last_segment("~/"), None);
    assert_eq!(last_segment("/"), None);
    assert_eq!(last_segment(""), None);
}

#[test]
fn going_back_to_a_listed_folder_uses_the_cache() {
    let mut browser = loaded(None, "/x/", "/x", &["a"]);
    let request = browser.begin("/x/a".into());
    assert!(browser.apply(&request, listing("/x/a", &["b"])));
    assert!(browser.needs_request("/x/").is_some());
    assert!(browser.restore_cached("/x/"));
    assert_eq!(browser.visible("/x/"), ["a"]);
    assert_eq!(browser.needs_request("/x/"), None);
    assert!(!browser.restore_cached("/y/"));
    let failed = browser.begin("/bad".into());
    assert!(browser.apply(&failed, Err("nope".into())));
    assert!(!browser.restore_cached("/bad/"), "errors are retried");
}
