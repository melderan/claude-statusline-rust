use crate::*;

// ─────────────────────────────────────────────────────────────────────
// Git info via gix (pure Rust)
// ─────────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GitInfo {
    pub(crate) branch: String,
    pub(crate) age_secs: Option<i64>,
    pub(crate) ahead: u32,
    pub(crate) behind: u32,
    pub(crate) dirty: bool,
    /// How far HEAD trails the remote's default branch: the branch name
    /// without the remote (`main`) and the number of its commits HEAD does
    /// not have. None when the repository has no such ref, or when that ref
    /// is HEAD's own upstream, because `behind` is then the same number.
    pub(crate) behind_default: Option<(String, u32)>,
}

/// What a git reading stores, with the commit time rather than an age, so a
/// cached reading still gives the right age when it is shown later.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct GitSnap {
    /// The directory the reading was taken for; a cache file whose `dir`
    /// differs (a hash collision) is not used.
    pub(crate) dir: String,
    /// Epoch seconds when the reading was taken.
    pub(crate) at: i64,
    pub(crate) branch: String,
    pub(crate) commit_time: Option<i64>,
    pub(crate) ahead: u32,
    pub(crate) behind: u32,
    pub(crate) dirty: bool,
    pub(crate) default_branch: Option<String>,
    pub(crate) behind_default: Option<u32>,
}

impl GitSnap {
    pub(crate) fn info(&self, now: i64) -> GitInfo {
        GitInfo {
            branch: self.branch.clone(),
            age_secs: self.commit_time.map(|t| now - t),
            ahead: self.ahead,
            behind: self.behind,
            dirty: self.dirty,
            behind_default: match (&self.default_branch, self.behind_default) {
                (Some(name), Some(n)) => Some((name.clone(), n)),
                _ => None,
            },
        }
    }
}

/// Seconds a git reading is reused for when `git_ttl` is not set. Claude
/// Code renders the status line many times a second while a reply streams.
/// On a 45-file checkout on a virtiofs mount the read costs about 3 ms of
/// CPU a render, against 1 ms for a render with the reading cached (measured
/// 2026-11-07), and its answer almost never changes inside a few seconds.
pub(crate) const GIT_TTL_DEFAULT: i64 = 3;

/// The git reading for `path`, reused from the cache file under `home` when
/// it is younger than `ttl` seconds. A `ttl` of 0 or an empty `home` reads
/// the repository every time. Any trouble with the cache file means a fresh
/// reading; the cache never decides what is shown, only how often git is read.
pub(crate) fn git_info_cached(path: &str, home: &str, ttl: i64, now: i64) -> Option<GitInfo> {
    if ttl <= 0 || home.is_empty() {
        return git_snap(path, now).map(|s| s.info(now));
    }
    let cache = git_cache_path(home, path);
    if let Some(snap) = read_git_cache(&cache, path, ttl, now) {
        return Some(snap.info(now));
    }
    let snap = git_snap(path, now)?;
    let _ = write_git_cache(&cache, &snap);
    Some(snap.info(now))
}

/// `~/.cache/claude-statusline-rust/git-<fnv1a of path>.json`: local disk,
/// one small file per directory the status line has been shown in.
pub(crate) fn git_cache_path(home: &str, path: &str) -> std::path::PathBuf {
    cache_dir(home).join(format!("git-{:016x}.json", fnv1a(path)))
}

/// The cached reading for `path` if it is from the last `ttl` seconds. A
/// reading stamped in the future (a clock that moved back) is not used.
pub(crate) fn read_git_cache(
    file: &std::path::Path,
    path: &str,
    ttl: i64,
    now: i64,
) -> Option<GitSnap> {
    let bytes = std::fs::read(file).ok()?;
    let snap: GitSnap = serde_json::from_slice(&bytes).ok()?;
    let age = now - snap.at;
    (snap.dir == path && (0..ttl).contains(&age)).then_some(snap)
}

pub(crate) fn write_git_cache(file: &std::path::Path, snap: &GitSnap) -> std::io::Result<()> {
    write_cache_file(
        file,
        &serde_json::to_vec(snap).map_err(std::io::Error::other)?,
    )
}

/// The directory every cache file of this program lives in, on local disk.
pub(crate) fn cache_dir(home: &str) -> std::path::PathBuf {
    std::path::Path::new(home).join(".cache/claude-statusline-rust")
}

/// Writes a cache file through a temporary file and a rename, so a reader
/// never sees half a file when two sessions share a directory.
pub(crate) fn write_cache_file(file: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = file
        .parent()
        .ok_or_else(|| std::io::Error::other("cache file has no directory"))?;
    std::fs::create_dir_all(dir)?;
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| std::io::Error::other("cache file has no name"))?;
    let tmp = file.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    if let Err(e) = std::fs::rename(&tmp, file) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// Reads the repository that contains `path`.
pub(crate) fn git_snap(path: &str, now: i64) -> Option<GitSnap> {
    let repo = gix::discover(path).ok()?;

    let head = repo.head().ok()?;
    let branch = match head.referent_name() {
        Some(n) => n.shorten().to_string(),
        None => "detached".to_string(),
    };

    let head_commit = repo.head_commit().ok();
    let commit_time = head_commit
        .as_ref()
        .and_then(|c| c.time().ok())
        .map(|t| t.seconds);

    let (ahead, behind) = ahead_behind(&repo).unwrap_or((0, 0));
    let dirty = is_dirty(&repo).unwrap_or(false);
    let (default_branch, behind_default) = match default_behind(&repo) {
        Some((name, n)) => (Some(name), Some(n)),
        None => (None, None),
    };

    Some(GitSnap {
        dir: path.to_string(),
        at: now,
        branch,
        commit_time,
        ahead,
        behind,
        dirty,
        default_branch,
        behind_default,
    })
}

pub(crate) fn ahead_behind(repo: &gix::Repository) -> Option<(u32, u32)> {
    let head = repo.head().ok()?;
    let head_ref = head.try_into_referent()?;
    let head_oid = head_ref.id();
    let upstream = head_ref
        .remote_tracking_ref_name(gix::remote::Direction::Fetch)?
        .ok()?;
    let upstream_ref = repo.find_reference(upstream.as_ref()).ok()?;
    let upstream_oid = upstream_ref.id();
    // The same counts as `git rev-list --left-right --count HEAD...@{u}`:
    // commits reachable from one tip and not from the other. Hiding the other
    // tip's ancestors is what makes this right across merge commits; a walk
    // that stops when it first meets the merge base counts commits older than
    // the base that the walk reaches first on another parent.
    let ahead = count_only(repo, head_oid.detach(), upstream_oid.detach())?;
    let behind = count_only(repo, upstream_oid.detach(), head_oid.detach())?;
    Some((ahead, behind))
}

/// The refs tried, in order, for the remote's default branch: what
/// `origin/HEAD` points at (set by `git clone` or `git remote set-head`),
/// then `origin/main`, then `origin/master`.
pub(crate) const DEFAULT_BRANCH_REFS: [&str; 3] = [
    "refs/remotes/origin/HEAD",
    "refs/remotes/origin/main",
    "refs/remotes/origin/master",
];

/// The remote's default branch and the commits on it that HEAD does not
/// have: (`main`, 812). It reads the remote-tracking ref, so the number is
/// as fresh as the last fetch, and it is the same count whether HEAD is the
/// local default branch or a branch started from it. None with no such ref,
/// on a detached HEAD with no commit, or when the ref is HEAD's own upstream
/// (the existing behind count already says it).
pub(crate) fn default_behind(repo: &gix::Repository) -> Option<(String, u32)> {
    let head_oid = repo.head_id().ok()?.detach();
    let upstream: Option<String> = repo
        .head()
        .ok()
        .and_then(|h| h.try_into_referent())
        .and_then(|r| {
            r.remote_tracking_ref_name(gix::remote::Direction::Fetch)?
                .ok()
                .map(|n| n.as_bstr().to_string())
        });
    for candidate in DEFAULT_BRANCH_REFS {
        let Ok(found) = repo.find_reference(candidate) else {
            continue;
        };
        // origin/HEAD is symbolic: follow it once to the branch it names.
        let symbolic: Option<gix::refs::FullName> = match found.target() {
            gix::refs::TargetRef::Symbolic(name) => Some(name.to_owned()),
            gix::refs::TargetRef::Object(_) => None,
        };
        let target = match symbolic {
            Some(name) => match repo.find_reference(name.as_ref()) {
                Ok(r) => r,
                Err(_) => continue,
            },
            None => found,
        };
        let full = target.name().as_bstr().to_string();
        if upstream.as_deref() == Some(full.as_str()) {
            return None;
        }
        let tip = target.target().try_id()?.to_owned();
        let n = count_only(repo, tip, head_oid)?;
        return Some((branch_part(&full).to_string(), n));
    }
    None
}

/// `refs/remotes/origin/main` reads `main`; `refs/remotes/origin/feat/x`
/// reads `feat/x`. Anything else is returned as it is.
pub(crate) fn branch_part(full: &str) -> &str {
    full.strip_prefix("refs/remotes/")
        .and_then(|rest| rest.split_once('/'))
        .map(|(_, branch)| branch)
        .unwrap_or(full)
}

/// Commits reachable from `tip` and not from `hidden`. None on any walk error.
pub(crate) fn count_only(
    repo: &gix::Repository,
    tip: gix::ObjectId,
    hidden: gix::ObjectId,
) -> Option<u32> {
    let mut n = 0u32;
    for info in repo.rev_walk([tip]).with_hidden([hidden]).all().ok()? {
        info.ok()?;
        n += 1;
    }
    Some(n)
}

#[cfg(test)]
#[path = "git_tests.rs"]
mod git_tests;

pub(crate) fn is_dirty(repo: &gix::Repository) -> Option<bool> {
    // gix::status returns an iterator of changes; any item means dirty.
    let platform = repo
        .status(gix::progress::Discard)
        .ok()?
        .index_worktree_submodules(gix::status::Submodule::AsConfigured { check_dirty: false });
    let mut iter = platform.into_iter(None).ok()?;
    Some(iter.next().is_some())
}
