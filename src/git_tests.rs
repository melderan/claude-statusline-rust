//! The git reading: the count behind the remote's default branch, checked
//! against git's own rev-list, and the cache that saves re-reading the
//! repository on every render.
use super::*;

fn fresh_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!(
        "csr-git-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Runs git in `dir` with a fixed identity and no global config; panics with
/// git's stderr on failure.
fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn commit(dir: &std::path::Path, msg: &str) {
    std::fs::write(dir.join(msg), msg).unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", msg]);
}

/// A repository whose `origin/<remote_branch>` is three commits past the
/// local `main`: commits A and B on main, then C, D and E only on the
/// remote-tracking ref, the way a fetch leaves a main nobody pulled.
fn stale_main(tag: &str, remote_branch: &str) -> std::path::PathBuf {
    let dir = fresh_dir(tag);
    git(&dir, &["init", "-q", "-b", "main"]);
    commit(&dir, "A");
    commit(&dir, "B");
    git(&dir, &["checkout", "-q", "-b", "upstream-work"]);
    commit(&dir, "C");
    commit(&dir, "D");
    commit(&dir, "E");
    let remote_ref = format!("refs/remotes/origin/{remote_branch}");
    git(&dir, &["update-ref", &remote_ref, "upstream-work"]);
    git(&dir, &["checkout", "-q", "main"]);
    git(&dir, &["branch", "-q", "-D", "upstream-work"]);
    git(
        &dir,
        &[
            "config",
            "remote.origin.url",
            "https://example.invalid/r.git",
        ],
    );
    git(
        &dir,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        ],
    );
    dir
}

#[test]
fn a_branch_started_from_a_stale_main_counts_behind_origin_main() {
    let dir = stale_main("feature", "main");
    git(&dir, &["checkout", "-q", "-b", "feature"]);
    commit(&dir, "F");
    let oracle = git(
        &dir,
        &["rev-list", "--count", "HEAD..refs/remotes/origin/main"],
    );
    assert_eq!(oracle, "3", "git's own count is the oracle");

    let repo = gix::open(&dir).unwrap();
    assert_eq!(default_behind(&repo), Some(("main".to_string(), 3)));
    // No upstream for the feature branch, so the upstream counts are absent.
    assert_eq!(ahead_behind(&repo), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn main_tracking_origin_main_shows_the_count_once() {
    let dir = stale_main("tracking", "main");
    git(&dir, &["config", "branch.main.remote", "origin"]);
    git(&dir, &["config", "branch.main.merge", "refs/heads/main"]);

    let repo = gix::open(&dir).unwrap();
    assert_eq!(ahead_behind(&repo), Some((0, 3)));
    assert_eq!(
        default_behind(&repo),
        None,
        "origin/main is the upstream, so `behind` already carries the number"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn origin_head_names_the_default_branch() {
    let dir = stale_main("symref", "trunk");
    git(
        &dir,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/trunk",
        ],
    );
    let repo = gix::open(&dir).unwrap();
    assert_eq!(default_behind(&repo), Some(("trunk".to_string(), 3)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn no_remote_tracking_ref_means_no_default_count() {
    let dir = fresh_dir("noremote");
    git(&dir, &["init", "-q", "-b", "main"]);
    commit(&dir, "A");
    let repo = gix::open(&dir).unwrap();
    assert_eq!(default_behind(&repo), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn branch_part_drops_the_remote() {
    assert_eq!(branch_part("refs/remotes/origin/main"), "main");
    assert_eq!(branch_part("refs/remotes/origin/feat/x"), "feat/x");
    assert_eq!(branch_part("refs/heads/main"), "refs/heads/main");
}

fn snap(dir: &str, at: i64) -> GitSnap {
    GitSnap {
        dir: dir.to_string(),
        at,
        branch: "cached".to_string(),
        commit_time: Some(at - 600),
        ahead: 1,
        behind: 2,
        dirty: true,
        default_branch: Some("main".to_string()),
        behind_default: Some(7),
    }
}

#[test]
fn a_cached_reading_is_used_inside_its_ttl_only() {
    let home = fresh_dir("cache-ttl");
    let file = git_cache_path(home.to_str().unwrap(), "/srv/app");
    write_git_cache(&file, &snap("/srv/app", 1_000)).unwrap();

    assert!(read_git_cache(&file, "/srv/app", 3, 1_000).is_some());
    assert!(read_git_cache(&file, "/srv/app", 3, 1_002).is_some());
    assert!(
        read_git_cache(&file, "/srv/app", 3, 1_003).is_none(),
        "at the ttl"
    );
    assert!(
        read_git_cache(&file, "/srv/app", 3, 999).is_none(),
        "a stamp in the future is not trusted"
    );
    assert!(
        read_git_cache(&file, "/srv/other", 3, 1_000).is_none(),
        "a file written for another directory is not used"
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn the_cache_skips_the_repository_and_ttl_zero_reads_it() {
    let dir = stale_main("cache-skip", "main");
    let path = dir.to_str().unwrap().to_string();
    let home = fresh_dir("cache-home");
    let h = home.to_str().unwrap();
    write_git_cache(&git_cache_path(h, &path), &snap(&path, 5_000)).unwrap();

    let cached = git_info_cached(&path, h, 3, 5_001).unwrap();
    assert_eq!(cached.branch, "cached", "inside the ttl the file answers");
    assert_eq!(
        cached.age_secs,
        Some(601),
        "the age is from the commit time"
    );
    assert_eq!(cached.behind_default, Some(("main".to_string(), 7)));

    let fresh = git_info_cached(&path, h, 0, 5_001).unwrap();
    assert_eq!(fresh.branch, "main", "ttl 0 reads the repository");

    let expired = git_info_cached(&path, h, 3, 5_010).unwrap();
    assert_eq!(
        expired.branch, "main",
        "past the ttl the repository is read"
    );
    let rewritten = read_git_cache(&git_cache_path(h, &path), &path, 3, 5_010).unwrap();
    assert_eq!(rewritten.branch, "main", "and the new reading is cached");
    assert_eq!(
        (
            rewritten.default_branch.as_deref(),
            rewritten.behind_default
        ),
        (Some("main"), Some(3)),
        "a main with no upstream set still shows how far origin/main is ahead"
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&home);
}
