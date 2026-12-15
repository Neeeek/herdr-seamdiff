//! Everything that talks to git: which files changed and their two versions.

use std::fs::{self, File};
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};

pub const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// How long `--fetch` waits for the remote.
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileStatus {
    Modified,
    Added,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Unmerged,
    Untracked,
}

impl FileStatus {
    fn from_code(c: char) -> FileStatus {
        match c {
            'A' => FileStatus::Added,
            'D' => FileStatus::Deleted,
            'R' => FileStatus::Renamed,
            'C' => FileStatus::Copied,
            'T' => FileStatus::TypeChanged,
            'U' => FileStatus::Unmerged,
            _ => FileStatus::Modified,
        }
    }

    pub fn has_left(self) -> bool {
        !matches!(
            self,
            FileStatus::Added | FileStatus::Untracked | FileStatus::Copied
        )
    }

    pub fn has_right(self) -> bool {
        self != FileStatus::Deleted
    }
}

#[derive(Clone, Debug)]
pub struct ChangedFile {
    /// Path on the right side (the left one for deletions), relative to the root.
    pub path: String,
    /// Path on the left side.
    pub old_path: String,
    pub status: FileStatus,
}

/// One side of a comparison.
#[derive(Clone, Debug)]
pub enum Source {
    Rev {
        rev: String,
        label: String,
    },
    Index,
    Worktree,
    /// A plain file outside of git (`--files a b`).
    File(PathBuf),
}

impl Source {
    pub fn label(&self) -> String {
        match self {
            Source::Rev { label, .. } => label.clone(),
            Source::Index => "Staged".into(),
            Source::Worktree => "Working tree".into(),
            Source::File(p) => p.display().to_string(),
        }
    }
}

/// What the viewer compares.
#[derive(Clone, Debug)]
pub struct Spec {
    pub left: Source,
    pub right: Source,
    /// Arguments for `git diff --name-status` that list exactly these changes.
    pub list_args: Vec<String>,
    pub include_untracked: bool,
}

pub enum Content {
    Text(String),
    Missing,
    Binary(u64),
    TooLarge(u64),
    Error(String),
}

#[derive(Clone)]
pub struct Repo {
    pub root: PathBuf,
}

/// A git command for the repository at `dir`.
///
/// The repository is not trusted: its `.git/config` may come from an archive
/// or from an agent. `core.fsmonitor` would run a command from it on every
/// comparison with the working tree; it is only a speed-up, so it is off.
/// (Clean filters stay: git-lfs depends on them, like `git status` does.)
fn git_cmd(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.current_dir(dir)
        .args(["-c", "core.quotepath=off"])
        .args(["-c", "core.fsmonitor=false"])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
    c
}

impl Repo {
    pub fn discover(cwd: &Path) -> Result<Repo> {
        let out = git_cmd(cwd)
            .args(["rev-parse", "--show-toplevel"])
            .output()
            .context("failed to run git")?;
        if !out.status.success() {
            bail!("not a git repository: {}", cwd.display());
        }
        let root = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Ok(Repo {
            root: PathBuf::from(root),
        })
    }

    fn run(&self, args: &[&str]) -> Result<(bool, Vec<u8>, String)> {
        let out = git_cmd(&self.root)
            .args(args)
            .output()
            .context("failed to run git")?;
        Ok((
            out.status.success(),
            out.stdout,
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ))
    }

    fn git(&self, args: &[&str]) -> Result<String> {
        let (ok, out, err) = self.run(args)?;
        if !ok {
            bail!("git {}: {}", args.join(" "), err);
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    fn resolve(&self, rev: &str) -> Option<String> {
        let tree = format!("{rev}^{{tree}}");
        let (ok, _, _) = self.run(&["rev-parse", "--verify", "-q", &tree]).ok()?;
        if !ok {
            return None;
        }
        let (ok, out, _) = self.run(&["rev-parse", "--verify", "-q", rev]).ok()?;
        ok.then(|| String::from_utf8_lossy(&out).trim().to_string())
    }

    fn short(&self, sha: &str) -> String {
        self.git(&["rev-parse", "--short", sha])
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| sha.chars().take(8).collect())
    }

    fn rev_source(&self, sha: &str, display: &str) -> Source {
        let short = self.short(sha);
        let label = if display == short || display.is_empty() {
            short
        } else {
            format!("{display} ({short})")
        };
        Source::Rev {
            rev: sha.to_string(),
            label,
        }
    }

    /// What origin's HEAD points to, such as `origin/main`, if it is set.
    fn origin_head(&self) -> Option<String> {
        let s = self
            .git(&["symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD"])
            .ok()?;
        let s = s.trim();
        (!s.is_empty()).then(|| s.to_string())
    }

    /// The branch new work is usually compared against: what origin's HEAD
    /// points to, else main or master, origin's copy before the local one
    /// (which is often behind).
    fn default_branch(&self) -> Option<String> {
        self.origin_head().or_else(|| {
            ["origin/main", "origin/master", "main", "master"]
                .into_iter()
                .find(|b| self.resolve(b).is_some())
                .map(str::to_string)
        })
    }

    /// The `--branch` comparison: merge base with the default branch ↔
    /// working tree.
    pub fn branch_spec(&self) -> Result<Spec> {
        let base_ref = self.default_branch().ok_or_else(|| {
            anyhow!("cannot find the default branch (origin/main, main or master)")
        })?;
        let tip = self
            .resolve(&base_ref)
            .ok_or_else(|| anyhow!("unknown revision: {base_ref}"))?;
        let base = self
            .git(&["merge-base", &base_ref, "HEAD"])
            .map(|s| s.trim().to_string())?;
        let tip_short = (tip != base).then(|| self.short(&tip));
        Ok(Spec {
            left: Source::Rev {
                label: base_label(&self.short(&base), &base_ref, tip_short.as_deref()),
                rev: base.clone(),
            },
            right: Source::Worktree,
            list_args: vec![base],
            include_untracked: true,
        })
    }

    /// The branch `--fetch` brings from origin: the one origin's HEAD points
    /// to, else main or master, whichever is known here.
    fn fetch_branch(&self) -> Option<String> {
        if let Some(h) = self.origin_head()
            && let Some(b) = h.strip_prefix("origin/")
        {
            return Some(b.to_string());
        }
        ["main", "master"]
            .into_iter()
            .find(|b| self.resolve(&format!("origin/{b}")).is_some())
            .or_else(|| {
                ["main", "master"]
                    .into_iter()
                    .find(|b| self.resolve(b).is_some())
            })
            .map(str::to_string)
    }

    /// Fetches the default branch from origin, for `--fetch`; Ok names the
    /// ref it updated, Err says in a few words why it could not.
    ///
    /// Unlike everything else here this talks to the network and writes to
    /// the repository (one remote-tracking ref), so it runs only when asked
    /// and as little of the repository's own setup as fetching allows: no
    /// hooks, no `ext::` transports, no submodules, no tags, no FETCH_HEAD,
    /// no prompts. It has no terminal either (a new session), so ssh or a
    /// credential helper cannot ask for a password over the viewer's screen;
    /// keys from an agent and stored credentials still work.
    pub fn fetch_base(&self) -> std::result::Result<String, String> {
        let (ok, _, _) = self
            .run(&["remote", "get-url", "origin"])
            .map_err(|e| e.to_string())?;
        if !ok {
            return Err("no remote named origin".into());
        }
        let branch = self
            .fetch_branch()
            .ok_or("cannot tell which branch to fetch")?;
        let refspec = format!("+refs/heads/{branch}:refs/remotes/origin/{branch}");
        let mut cmd = git_cmd(&self.root);
        cmd.args(["-c", "protocol.ext.allow=never"])
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(["fetch", "--quiet", "--no-tags", "--no-recurse-submodules"])
            .args(["--no-write-fetch-head", "origin", &refspec])
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GCM_INTERACTIVE", "never")
            .env("SSH_ASKPASS_REQUIRE", "never")
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        // SAFETY: setsid is async-signal-safe and touches no memory.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        let mut child = cmd.spawn().map_err(|e| format!("cannot run git: {e}"))?;
        let mut stderr = child.stderr.take();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut s = String::new();
            if let Some(e) = stderr.as_mut() {
                let _ = e.read_to_string(&mut s);
            }
            let _ = tx.send(s);
        });
        let deadline = Instant::now() + FETCH_TIMEOUT;
        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(50)),
                Ok(None) => {
                    // git leads its own process group: ssh goes with it.
                    // SAFETY: plain syscall on a process group we started.
                    unsafe {
                        libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
                    }
                    let _ = child.wait();
                    return Err("timed out".into());
                }
                Err(e) => return Err(e.to_string()),
            }
        };
        if status.success() {
            return Ok(format!("origin/{branch}"));
        }
        // A daemon git started (a credential cache) may hold the pipe open.
        let err = rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
        Err(fetch_error(&err).unwrap_or_else(|| format!("git fetch failed ({status})")))
    }

    /// Turns command line arguments into a comparison:
    /// * nothing: HEAD ↔ working tree (staged, unstaged and untracked changes)
    /// * `--staged`: HEAD ↔ index
    /// * `--branch`: merge-base with the default branch ↔ working tree
    /// * `rev`: rev ↔ working tree
    /// * `a b` or `a..b`: a ↔ b; `a...b`: merge-base(a, b) ↔ b
    pub fn spec(&self, revs: &[String], staged: bool, branch: bool) -> Result<Spec> {
        let head_sha = self.resolve("HEAD");
        let head = match &head_sha {
            Some(sha) => self.rev_source(sha, "HEAD"),
            None => {
                let empty = self.git(&["hash-object", "-t", "tree", "/dev/null"])?;
                Source::Rev {
                    rev: empty.trim().to_string(),
                    label: "(no commits)".into(),
                }
            }
        };
        let head_rev = match &head {
            Source::Rev { rev, .. } => rev.clone(),
            _ => unreachable!(),
        };

        if staged {
            return Ok(Spec {
                left: head,
                right: Source::Index,
                list_args: vec!["--cached".into(), head_rev],
                include_untracked: false,
            });
        }

        if branch {
            return self.branch_spec();
        }

        let (a, b, merge_base) = match revs {
            [] => {
                return Ok(Spec {
                    left: head,
                    right: Source::Worktree,
                    list_args: vec![head_rev],
                    include_untracked: true,
                });
            }
            [one] if one.contains("...") => {
                let (a, b) = one.split_once("...").unwrap();
                (a.to_string(), Some(b.to_string()), true)
            }
            [one] if one.contains("..") => {
                let (a, b) = one.split_once("..").unwrap();
                (a.to_string(), Some(b.to_string()), false)
            }
            [one] => (one.clone(), None, false),
            [a, b] => (a.clone(), Some(b.clone()), false),
            _ => bail!("expected at most two revisions"),
        };
        let a = if a.is_empty() { "HEAD".to_string() } else { a };
        let a_sha = self
            .resolve(&a)
            .ok_or_else(|| anyhow!("unknown revision: {a}"))?;

        let Some(b) = b else {
            return Ok(Spec {
                left: self.rev_source(&a_sha, &a),
                right: Source::Worktree,
                list_args: vec![a_sha],
                include_untracked: false,
            });
        };
        let b = if b.is_empty() { "HEAD".to_string() } else { b };
        let b_sha = self
            .resolve(&b)
            .ok_or_else(|| anyhow!("unknown revision: {b}"))?;
        let (left_sha, left_name) = if merge_base {
            let mb = self.git(&["merge-base", &a_sha, &b_sha])?;
            (mb.trim().to_string(), format!("merge-base {a}"))
        } else {
            (a_sha, a)
        };
        Ok(Spec {
            left: self.rev_source(&left_sha, &left_name),
            right: self.rev_source(&b_sha, &b),
            list_args: vec![left_sha, b_sha],
            include_untracked: false,
        })
    }

    pub fn changes(&self, spec: &Spec) -> Result<Vec<ChangedFile>> {
        let mut args = vec!["diff", "--name-status", "-z", "-M", "--no-ext-diff"];
        args.extend(spec.list_args.iter().map(String::as_str));
        args.push("--");
        let out = self.git(&args)?;
        let mut parts = out.split('\0');
        let mut files = Vec::new();
        while let Some(st) = parts.next() {
            let Some(code) = st.chars().next() else {
                continue;
            };
            let status = FileStatus::from_code(code);
            if matches!(status, FileStatus::Renamed | FileStatus::Copied) {
                let old_path = parts.next().unwrap_or_default().to_string();
                let path = parts.next().unwrap_or_default().to_string();
                files.push(ChangedFile {
                    path,
                    old_path,
                    status,
                });
            } else {
                let path = parts.next().unwrap_or_default().to_string();
                files.push(ChangedFile {
                    old_path: path.clone(),
                    path,
                    status,
                });
            }
        }
        if spec.include_untracked {
            let out = self.git(&["ls-files", "--others", "--exclude-standard", "-z"])?;
            for p in out.split('\0').filter(|p| !p.is_empty()) {
                files.push(ChangedFile {
                    path: p.to_string(),
                    old_path: p.to_string(),
                    status: FileStatus::Untracked,
                });
            }
        }
        Ok(files)
    }

    pub fn read(&self, src: &Source, path: &str) -> Content {
        match src {
            Source::Worktree => read_file(&self.root.join(path)),
            Source::File(p) => read_file(p),
            Source::Index | Source::Rev { .. } => {
                let spec = match src {
                    Source::Rev { rev, .. } => format!("{rev}:{path}"),
                    _ => format!(":{path}"),
                };
                // Ask for the size first, so a huge blob is never loaded.
                if let Ok((true, out, _)) = self.run(&["cat-file", "-s", &spec])
                    && let Ok(size) = String::from_utf8_lossy(&out).trim().parse::<u64>()
                    && size > MAX_FILE_BYTES
                {
                    return Content::TooLarge(size);
                }
                match self.run(&["cat-file", "blob", &spec]) {
                    Ok((true, bytes, _)) => classify(bytes),
                    Ok((false, _, _)) => match self.git(&["cat-file", "-t", &spec]) {
                        Ok(t) if t.trim() == "commit" => Content::Error("Submodule".into()),
                        _ => Content::Missing,
                    },
                    Err(e) => Content::Error(e.to_string()),
                }
            }
        }
    }
}

/// The left label of a branch review: the merge base and the ref it came
/// from, with the ref's own tip when it has moved on since.
fn base_label(base: &str, from: &str, tip: Option<&str>) -> String {
    match tip {
        Some(tip) => format!("base {base} ({from} @ {tip})"),
        None => format!("base {base} ({from})"),
    }
}

/// The line of git's complaint worth showing: the first that says what
/// went wrong (ssh's own comes before git's "fatal:"), without the prefix,
/// shortened.
fn fetch_error(stderr: &str) -> Option<String> {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let line = lines
        .iter()
        .find(|l| {
            ["ssh: ", "fatal: ", "error: "]
                .iter()
                .any(|p| l.starts_with(p))
        })
        .or(lines.last())?;
    let line = ["fatal: ", "error: "]
        .iter()
        .find_map(|p| line.strip_prefix(p))
        .unwrap_or(line);
    let mut s: String = line.chars().take(120).collect();
    if line.chars().count() > 120 {
        s.push('…');
    }
    Some(s)
}

pub fn read_file(p: &Path) -> Content {
    let meta = match fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(_) => return Content::Missing,
    };
    if meta.file_type().is_symlink() {
        return match fs::read_link(p) {
            Ok(t) => Content::Text(t.display().to_string()),
            Err(e) => Content::Error(e.to_string()),
        };
    }
    if meta.is_dir() {
        return Content::Error("Submodule or directory".into());
    }
    // A FIFO or a device would block or never end.
    if !meta.is_file() {
        return Content::Error("Not a regular file".into());
    }
    if meta.len() > MAX_FILE_BYTES {
        return Content::TooLarge(meta.len());
    }
    // The file may grow while it is read: read no more than the limit.
    let mut bytes = Vec::new();
    match File::open(p).and_then(|f| f.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)) {
        Ok(_) => classify(bytes),
        Err(e) => Content::Error(e.to_string()),
    }
}

fn classify(bytes: Vec<u8>) -> Content {
    let len = bytes.len() as u64;
    if len > MAX_FILE_BYTES {
        return Content::TooLarge(len);
    }
    if bytes[..bytes.len().min(8000)].contains(&0) {
        return Content::Binary(len);
    }
    match String::from_utf8(bytes) {
        Ok(s) => Content::Text(s),
        Err(e) => Content::Text(String::from_utf8_lossy(e.as_bytes()).into_owned()),
    }
}

/// Splits text into lines the way git counts them: a trailing newline does
/// not start another line, and CR of CRLF endings is dropped.
pub fn split_lines(s: &str) -> Vec<String> {
    if s.is_empty() {
        return Vec::new();
    }
    let body = s.strip_suffix('\n').unwrap_or(s);
    body.split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_labels() {
        assert_eq!(
            base_label("3f2c1a9", "origin/main", None),
            "base 3f2c1a9 (origin/main)"
        );
        assert_eq!(
            base_label("3f2c1a9", "origin/main", Some("a01e18e")),
            "base 3f2c1a9 (origin/main @ a01e18e)"
        );
    }

    #[test]
    fn fetch_errors() {
        assert_eq!(fetch_error(""), None);
        assert_eq!(
            fetch_error("fatal: unable to access 'https://x/': Could not resolve host: x\n\n"),
            Some("unable to access 'https://x/': Could not resolve host: x".into())
        );
        assert_eq!(
            fetch_error(&"e".repeat(200)).map(|s| s.chars().count()),
            Some(121)
        );
        let ssh = "ssh: Could not resolve hostname x: Name or service not known\n\
                   fatal: Could not read from remote repository.\n\n\
                   Please make sure you have the correct access rights\n\
                   and the repository exists.\n";
        assert_eq!(
            fetch_error(ssh),
            Some("ssh: Could not resolve hostname x: Name or service not known".into())
        );
    }

    #[test]
    fn splits_like_git() {
        assert_eq!(split_lines(""), Vec::<String>::new());
        assert_eq!(split_lines("a"), vec!["a"]);
        assert_eq!(split_lines("a\n"), vec!["a"]);
        assert_eq!(split_lines("a\r\nb\r\n"), vec!["a", "b"]);
        assert_eq!(split_lines("\n"), vec![""]);
        assert_eq!(split_lines("a\n\nb"), vec!["a", "", "b"]);
    }
}
