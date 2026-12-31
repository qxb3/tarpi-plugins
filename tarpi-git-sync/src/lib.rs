//! Git sync provider plugin. Implements the host sync provider worker ops
//! (`sync.prepare`, `sync.open`, `sync.head`, `sync.fetch`, `sync.commit`,
//! `sync.set_scope`, `sync.status`, `sync.close`) over the Git CLI.

use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tarpi_plugin::*;

const ITEM_SETTINGS_FILE: &str = ".item-settings";
const DEFAULT_MAX_GIT_HISTORY: u64 = 500;
const CORE_ITEMS: &[&str] = &[
    "chat",
    "api",
    "formatting",
    "system",
    "config",
    "preset",
    "command_hist",
];

#[derive(Clone, Debug)]
struct GitConfig {
    remote: String,
    branch: String,
    path: Option<String>,
    auth: String,
    token_env: Option<String>,
    clean_api_keys: bool,
    interval_secs: u64,
    max_git_history: u64,
}

fn fnv_hex(bytes: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

fn valid_branch(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 200
        && !s.starts_with('-')
        && !s.starts_with('/')
        && !s.ends_with('/')
        && !s.contains("..")
        && !s.contains("//")
        && !s.chars().any(|c| c.is_control() || c.is_whitespace() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
}

fn valid_prefix(s: &str) -> bool {
    if s.is_empty() || s.len() > 200 || s.starts_with('/') || s.ends_with('/') || s.contains("..") {
        return false;
    }
    !s.split('/').any(|c| c.is_empty() || c == "." || c == ".." || c.chars().any(char::is_control))
}

fn parse_config(v: &Value) -> Result<GitConfig, String> {
    if !v.is_object() {
        return Err("sync.git: configuration section must be a mapping".into());
    }
    let get_s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    let remote = get_s("remote")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "sync.git.remote is required".to_string())?;
    if remote.chars().any(char::is_control) || remote.starts_with('-') {
        return Err("sync.git.remote: expected a Git URL or path without control characters".into());
    }
    if let Some((scheme, rest)) = remote.split_once("://") {
        let authority = rest.split('/').next().unwrap_or("");
        if matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https")
            && authority.contains('@')
        {
            return Err("sync.git.remote must not embed credentials in an http(s) URL; use auth/token_env or a credential helper".into());
        }
    }
    let branch = get_s("branch").unwrap_or_else(|| "main".into());
    if !valid_branch(&branch) {
        return Err(format!("sync.git.branch: invalid branch name `{branch}`"));
    }
    let path = get_s("path")
        .map(|p| p.trim().trim_matches('/').to_string())
        .filter(|p| !p.is_empty());
    if let Some(p) = &path {
        if !valid_prefix(p) {
            return Err(format!("sync.git.path: invalid repository path `{p}`"));
        }
    }
    let auth = get_s("auth").unwrap_or_else(|| "auto".into());
    if !matches!(auth.as_str(), "auto" | "ssh" | "token" | "helper") {
        return Err(format!(
            "sync.git.auth: expected auto, ssh, token or helper, got `{auth}`"
        ));
    }
    let is_ssh = remote.starts_with("ssh://")
        || remote.starts_with("git@")
        || (remote.contains(':') && !remote.contains("://") && !Path::new(&remote).exists());
    let is_http = remote.starts_with("http://") || remote.starts_with("https://");
    match auth.as_str() {
        "ssh" if !is_ssh => {
            return Err(format!(
                "sync.git.auth: `ssh` requires an SSH remote, got `{remote}`"
            ))
        }
        "token" | "helper" if !is_http => {
            return Err(format!(
                "sync.git.auth: `{auth}` requires an http(s) remote, got `{remote}`"
            ))
        }
        _ => {}
    }
    let token_env = get_s("token_env");
    if let Some(e) = &token_env {
        if e.trim().is_empty()
            || !e
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
            || e.chars().next().is_some_and(|c| c.is_ascii_digit())
        {
            return Err("sync.git.token_env: invalid environment variable name".into());
        }
    }
    Ok(GitConfig {
        remote,
        branch,
        path,
        auth,
        token_env,
        clean_api_keys: v
            .get("clean_api_keys")
            .and_then(|x| x.as_bool())
            .unwrap_or(true),
        interval_secs: v.get("interval_secs").and_then(|x| x.as_u64()).unwrap_or(60),
        max_git_history: v
            .get("max_git_history")
            .and_then(|x| x.as_u64())
            .unwrap_or(DEFAULT_MAX_GIT_HISTORY),
    })
}

fn paths_map(v: &Value) -> HashMap<String, String> {
    v.get("paths")
        .and_then(|p| p.as_object())
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

fn run_git(
    args: &[&str],
    cwd: Option<&Path>,
    stdin: Option<&[u8]>,
    envs: &[(&str, &str)],
) -> Result<std::process::Output, String> {
    use std::io::Read;
    let mut cmd = Command::new("git");
    cmd.args(args)
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("GIT_TERMINAL_PROMPT", "0");
    if let Some(c) = cwd {
        cmd.current_dir(c);
    }
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot run git (is Git installed?): {e}"))?;
    let writer = if let Some(data) = stdin {
        child.stdin.take().map(|mut sin| {
            let data = data.to_vec();
            std::thread::spawn(move || {
                let _ = sin.write_all(&data);
            })
        })
    } else {
        None
    };
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "git stdout pipe unavailable".to_string())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "git stderr pipe unavailable".to_string())?;
    let out_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut stdout = stdout;
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let err_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut stderr = stderr;
        let _ = stderr.read_to_end(&mut buf);
        buf
    });
    let timeout = if args
        .iter()
        .any(|a| matches!(*a, "fetch" | "push" | "ls-remote"))
    {
        Duration::from_secs(30)
    } else {
        Duration::from_secs(60)
    };
    let start = Instant::now();
    let mut poll_ms = 1u64;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    // Reader/writer threads own the pipe ends and exit when
                    // the killed process closes them; do not block the caller
                    // on a descendant that might still hold them open.
                    return Err(format!(
                        "git {} timed out after {}s",
                        args.join(" "),
                        timeout.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(poll_ms));
                poll_ms = (poll_ms * 2).min(10);
            }
            Err(e) => return Err(format!("git wait failed: {e}")),
        }
    };
    let stdout = out_reader.join().unwrap_or_default();
    let stderr = err_reader.join().unwrap_or_default();
    if let Some(writer) = writer {
        let _ = writer.join();
    }
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

fn run_git_ok(
    args: &[&str],
    cwd: Option<&Path>,
    stdin: Option<&[u8]>,
    envs: &[(&str, &str)],
) -> Result<Vec<u8>, String> {
    let out = run_git(args, cwd, stdin, envs)?;
    if !out.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.first().copied().unwrap_or(""),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out.stdout)
}

fn redact_remote(s: &str) -> String {
    if let Some((scheme, rest)) = s.split_once("://") {
        if let Some(at) = rest.find('@') {
            return format!("{scheme}://{}", &rest[at + 1..]);
        }
    }
    s.to_string()
}

fn is_non_fast_forward(text: &str) -> bool {
    let t = text.to_lowercase();
    t.contains("non-fast-forward")
        || t.contains("fetch first")
        || t.contains("tip of your current branch is behind")
        || t.contains("updates were rejected because the remote contains work")
}

fn item_of_path(path: &str) -> Option<String> {
    if let Some(rest) = path.strip_prefix("plugins/") {
        let mut p = rest.splitn(4, '/');
        let plugin = p.next()?;
        let sync = p.next()?;
        let cat = p.next()?;
        let rel = p.next()?;
        if sync == "sync" && !rel.is_empty() {
            return Some(format!("x.{plugin}.{cat}"));
        }
        return None;
    }
    let item = match path {
        "api.yaml" => "api",
        "formatting.yaml" => "formatting",
        "system-prompt.jsonl" | "vector-memory.yaml" | "embeddings.yaml" => "system",
        "config.yaml" => "config",
        "command_history" => "command_hist",
        p if p.starts_with("presets/") => "preset",
        p if p.starts_with("chats/")
            || p.starts_with("characters/")
            || p.starts_with("lorebooks/")
            || p.starts_with("persona/")
            || p == "global-variables.json" =>
        {
            "chat"
        }
        _ => return None,
    };
    Some(item.to_string())
}

fn valid_path(p: &str) -> bool {
    if p.is_empty() || p.len() > 400 || p.contains(['\\', '\0']) {
        return false;
    }
    let parts: Vec<&str> = p.split('/').collect();
    if parts.len() > 8 {
        return false;
    }
    if parts
        .iter()
        .any(|c| c.is_empty() || *c == "." || *c == ".." || c.chars().any(char::is_control))
    {
        return false;
    }
    let last = parts.last().copied().unwrap_or("");
    if last.ends_with(".tmp") || last.ends_with(".tmp-sync") || last.contains(".conflict-") {
        return false;
    }
    item_of_path(p).is_some()
}

fn parse_item_settings(bytes: &[u8]) -> Result<Vec<String>, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| ".item-settings is not UTF-8".to_string())?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for raw in trimmed
        .split(|c: char| c == ',' || c.is_whitespace())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if CORE_ITEMS.contains(&raw) {
            out.push(raw.to_string());
        } else if let Some(rest) = raw.strip_prefix("x.") {
            let parts: Vec<&str> = rest.split('.').collect();
            if parts.len() >= 2 && parts.iter().all(|p| !p.is_empty()) {
                out.push(raw.to_string());
            } else {
                return Err(format!("remote .item-settings: invalid item `{raw}`"));
            }
        } else {
            return Err(format!("remote .item-settings: unknown item `{raw}`"));
        }
    }
    Ok(out)
}

fn ls_remote_head_raw(
    remote: &str,
    branch: &str,
    root: &Path,
    envs: &[(&str, &str)],
) -> Result<Option<String>, String> {
    let refname = format!("refs/heads/{branch}");
    let out = run_git_ok(
        &["ls-remote", "--heads", remote, &refname],
        Some(root),
        None,
        envs,
    )?;
    let text = String::from_utf8_lossy(&out);
    for line in text.lines() {
        if let Some(oid) = line.split_whitespace().next() {
            if matches!(oid.len(), 40 | 64) && oid.chars().all(|c| c.is_ascii_hexdigit()) {
                return Ok(Some(oid.to_string()));
            }
        }
    }
    Ok(None)
}

struct RewriteCommit {
    tree: Vec<u8>,
    author: Vec<u8>,
    committer: Vec<u8>,
    message: Vec<u8>,
}

fn parse_rewrite_commit(raw: &[u8]) -> Result<RewriteCommit, String> {
    let split = raw
        .windows(2)
        .position(|w| w == b"\n\n")
        .ok_or_else(|| "malformed Git commit object".to_string())?;
    let header = &raw[..split];
    let message = &raw[split + 2..];
    let mut tree = None;
    let mut author = None;
    let mut committer = None;
    for line in header.split(|&b| b == b'\n') {
        if let Some(v) = line.strip_prefix(b"tree ") {
            tree = Some(v.to_vec());
        } else if let Some(v) = line.strip_prefix(b"author ") {
            author = Some(v.to_vec());
        } else if let Some(v) = line.strip_prefix(b"committer ") {
            committer = Some(v.to_vec());
        }
    }
    Ok(RewriteCommit {
        tree: tree.ok_or_else(|| "Git commit has no tree".to_string())?,
        author: author.ok_or_else(|| "Git commit has no author".to_string())?,
        committer: committer.ok_or_else(|| "Git commit has no committer".to_string())?,
        message: message.to_vec(),
    })
}

fn parse_cat_file_batch(
    out: &[u8],
    count: usize,
    expected_kind: Option<&[u8]>,
) -> Result<Vec<Option<Vec<u8>>>, String> {
    let mut pos = 0usize;
    let mut raws = Vec::with_capacity(count);
    for _ in 0..count {
        let rel_nl = out[pos..]
            .iter()
            .position(|&b| b == b'\n')
            .ok_or_else(|| "malformed git cat-file --batch output".to_string())?;
        let nl = pos + rel_nl;
        let header = &out[pos..nl];
        let mut parts = header.split(|&b| b == b' ');
        let _oid = parts.next();
        let kind = parts.next().unwrap_or_default();
        if kind == b"missing" {
            raws.push(None);
            pos = nl + 1;
            continue;
        }
        if let Some(expected) = expected_kind {
            if kind != expected {
                return Err(format!(
                    "git cat-file --batch returned unexpected object kind {}",
                    String::from_utf8_lossy(kind)
                ));
            }
        }
        let size: usize = std::str::from_utf8(parts.next().unwrap_or_default())
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| "malformed git cat-file --batch size".to_string())?;
        let start = nl + 1;
        let end = start
            .checked_add(size)
            .filter(|end| *end <= out.len())
            .ok_or_else(|| "truncated git cat-file --batch object".to_string())?;
        raws.push(Some(out[start..end].to_vec()));
        pos = end;
        if pos < out.len() && out[pos] == b'\n' {
            pos += 1;
        }
    }
    Ok(raws)
}

fn fast_import_stream(raws: &[Vec<u8>], temp_ref: &str) -> Result<Vec<u8>, String> {
    let mut stream = Vec::new();
    for raw in raws {
        let c = parse_rewrite_commit(raw)?;
        stream.extend_from_slice(b"commit ");
        stream.extend_from_slice(temp_ref.as_bytes());
        stream.push(b'\n');
        stream.extend_from_slice(b"author ");
        stream.extend_from_slice(&c.author);
        stream.push(b'\n');
        stream.extend_from_slice(b"committer ");
        stream.extend_from_slice(&c.committer);
        stream.push(b'\n');
        stream.extend_from_slice(format!("data {}\n", c.message.len()).as_bytes());
        stream.extend_from_slice(&c.message);
        stream.push(b'\n');
        stream.extend_from_slice(b"M 040000 ");
        stream.extend_from_slice(&c.tree);
        stream.extend_from_slice(b" \"\"\n");
    }
    Ok(stream)
}

struct GitSession {
    config: GitConfig,
    root: PathBuf,
    cache_dir: PathBuf,
    repo: PathBuf,
    env: Vec<(String, String)>,
    _askpass: Option<PathBuf>,
    last_oids: HashMap<String, String>,
    last_revision: String,
    last_scope: Option<Vec<String>>,
    last_head_json: Option<Value>,
}

impl GitSession {
    fn full_repo_path(&self, rel: &str) -> String {
        match &self.config.path {
            Some(prefix) => format!("{prefix}/{rel}"),
            None => rel.to_string(),
        }
    }

    fn branch_ref(&self) -> String {
        format!("refs/heads/{}", self.config.branch)
    }

    fn ls_remote_head(&self) -> Result<Option<String>, String> {
        let out = run_git_ok(
            &["ls-remote", "--heads", &self.config.remote, &self.branch_ref()],
            Some(&self.root),
            None,
            &self.env_refs(),
        )?;
        let text = String::from_utf8_lossy(&out);
        for line in text.lines() {
            if let Some(oid) = line.split_whitespace().next() {
                if matches!(oid.len(), 40 | 64) && oid.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Ok(Some(oid.to_string()));
                }
            }
        }
        Ok(None)
    }

    fn env_refs(&self) -> Vec<(&str, &str)> {
        self.env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
    }

    fn fetch_tip(&self, known_oid: &str) -> Result<Option<String>, String> {
        let repo = self.repo.to_string_lossy().to_string();
        let refspec = format!("+{}:refs/tarpi/remote", self.branch_ref());
        let out = run_git(
            &["--git-dir", &repo, "fetch", "--quiet", "--no-tags", &self.config.remote, &refspec],
            Some(&self.root),
            None,
            &self.env_refs(),
        )?;
        if !out.status.success() {
            return Err(format!(
                "git fetch from {} failed: {}",
                redact_remote(&self.config.remote),
                redact_remote(String::from_utf8_lossy(&out.stderr).trim())
            ));
        }
        let fetched = String::from_utf8_lossy(&run_git_ok(
            &["--git-dir", &repo, "rev-parse", "refs/tarpi/remote"],
            Some(&self.root),
            None,
            &self.env_refs(),
        )?)
        .trim()
        .to_string();
        let oid = if fetched.is_empty() { known_oid } else { fetched.as_str() };
        // Verify the object is present (the remote branch may be unborn).
        let verify = run_git(
            &["--git-dir", &repo, "cat-file", "-e", &format!("{oid}^{{commit}}")],
            Some(&self.root),
            None,
            &self.env_refs(),
        )?;
        if !verify.status.success() {
            return Err("fetched Git commit object is missing".into());
        }
        Ok(Some(self.trim_history(oid)?.unwrap_or_else(|| oid.to_string())))
    }

    fn fetch_head(&self) -> Result<Option<String>, String> {
        let Some(oid) = self.ls_remote_head()? else {
            return Ok(None);
        };
        self.fetch_tip(&oid)
    }

    fn has_local_commit(&self, oid: &str) -> bool {
        let repo = self.repo.to_string_lossy().to_string();
        run_git(
            &["--git-dir", &repo, "cat-file", "-e", &format!("{oid}^{{commit}}")],
            Some(&self.root),
            None,
            &self.env_refs(),
        )
        .map(|o| o.status.success())
        .unwrap_or(false)
    }

    fn cat_file_blobs(&self, oids: &[String]) -> Result<Vec<Option<Vec<u8>>>, String> {
        if oids.is_empty() {
            return Ok(Vec::new());
        }
        let repo = self.repo.to_string_lossy().to_string();
        let mut input = String::with_capacity(oids.iter().map(|o| o.len() + 1).sum());
        for oid in oids {
            input.push_str(oid);
            input.push('\n');
        }
        let out = run_git_ok(
            &["--git-dir", &repo, "cat-file", "--batch"],
            Some(&self.root),
            Some(input.as_bytes()),
            &self.env_refs(),
        )?;
        parse_cat_file_batch(&out, oids.len(), Some(b"blob"))
    }

    fn rev_list(&self, tip: &str, max_count: u64) -> Result<Vec<String>, String> {
        let repo = self.repo.to_string_lossy().to_string();
        let out = run_git_ok(
            &[
                "--git-dir",
                &repo,
                "rev-list",
                &format!("--max-count={max_count}"),
                tip,
            ],
            Some(&self.root),
            None,
            &self.env_refs(),
        )?;
        Ok(String::from_utf8_lossy(&out)
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect())
    }

    /// Cap the remote branch at `max_git_history` commits by rewriting the
    /// kept chain in one fast-import batch and force-pushing it with a lease
    /// against `tip`.
    fn trim_history(&self, tip: &str) -> Result<Option<String>, String> {
        let limit = self.config.max_git_history;
        if limit == 0 {
            return Ok(None);
        }
        let probe = limit.saturating_add(1);
        let commits = self.rev_list(tip, probe)?;
        if (commits.len() as u64) <= limit {
            return Ok(None);
        }
        let keep = limit.min(usize::MAX as u64) as usize;
        let kept: Vec<String> = commits[..keep].iter().rev().cloned().collect();
        let repo = self.repo.to_string_lossy().to_string();
        let mut batch_in = String::new();
        for oid in &kept {
            batch_in.push_str(oid);
            batch_in.push('\n');
        }
        let batch_out = run_git_ok(
            &["--git-dir", &repo, "cat-file", "--batch"],
            Some(&self.root),
            Some(batch_in.as_bytes()),
            &self.env_refs(),
        )?;
        let raws: Vec<Vec<u8>> = parse_cat_file_batch(&batch_out, kept.len(), Some(b"commit"))?
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| "git cat-file --batch returned a missing commit".to_string())?;
        let temp_ref = format!("refs/tarpi/trim-{}", std::process::id());
        let _ = run_git(
            &["--git-dir", &repo, "update-ref", "-d", &temp_ref],
            Some(&self.root),
            None,
            &self.env_refs(),
        );
        let stream = fast_import_stream(&raws, &temp_ref)?;
        run_git_ok(
            &["--git-dir", &repo, "fast-import", "--quiet"],
            Some(&self.root),
            Some(&stream),
            &self.env_refs(),
        )?;
        let out = run_git_ok(
            &["--git-dir", &repo, "rev-parse", &temp_ref],
            Some(&self.root),
            None,
            &self.env_refs(),
        )?;
        let new_tip = String::from_utf8_lossy(&out).trim().to_string();
        let _ = run_git(
            &["--git-dir", &repo, "update-ref", "-d", &temp_ref],
            Some(&self.root),
            None,
            &self.env_refs(),
        );
        if new_tip.is_empty() {
            return Err("fast-import returned no trimmed commit".into());
        }
        let lease = format!(
            "--force-with-lease=refs/heads/{}:{}",
            self.config.branch, tip
        );
        let refspec = format!("{}:refs/heads/{}", new_tip, self.config.branch);
        let out = run_git(
            &[
                "--git-dir",
                &repo,
                "push",
                "--quiet",
                "--no-verify",
                &lease,
                &self.config.remote,
                &refspec,
            ],
            Some(&self.root),
            None,
            &self.env_refs(),
        )?;
        if !out.status.success() {
            let text = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            return Err(format!(
                "git history trim push to {} failed: {}",
                redact_remote(&self.config.remote),
                redact_remote(text.trim())
            ));
        }
        run_git_ok(
            &["--git-dir", &repo, "update-ref", "refs/tarpi/remote", &new_tip],
            Some(&self.root),
            None,
            &self.env_refs(),
        )?;
        // Drop rewritten-away objects from the local bare cache.
        let _ = run_git(
            &["--git-dir", &repo, "gc", "--prune=now", "--quiet"],
            Some(&self.root),
            None,
            &self.env_refs(),
        );
        Ok(Some(new_tip))
    }

    fn commit_time_ms(&self, oid: &str) -> u64 {
        let repo = self.repo.to_string_lossy().to_string();
        run_git_ok(
            &["--git-dir", &repo, "show", "-s", "--format=%ct", oid],
            Some(&self.root),
            None,
            &self.env_refs(),
        )
        .ok()
        .and_then(|b| String::from_utf8_lossy(&b).trim().parse::<u64>().ok())
        .map(|s| s.saturating_mul(1000))
        .unwrap_or(0)
    }

    fn head(&mut self) -> Result<Value, String> {
        let Some(remote_oid) = self.ls_remote_head()? else {
            self.last_oids.clear();
            self.last_revision = String::new();
            self.last_scope = Some(Vec::new());
            self.last_head_json = None;
            return Ok(json!({"revision":"", "entries":[], "unreadable":[], "scope": []}));
        };
        if remote_oid == self.last_revision {
            if let Some(cached) = &self.last_head_json {
                return Ok(cached.clone());
            }
        }
        let Some(oid) = self.fetch_tip(&remote_oid)? else {
            return Ok(json!({"revision":"", "entries":[], "unreadable":[], "scope": []}));
        };
        let repo = self.repo.to_string_lossy().to_string();
        let tree = run_git_ok(
            &["--git-dir", &repo, "ls-tree", "-r", "-z", &oid],
            Some(&self.root),
            None,
            &self.env_refs(),
        )?;
        let items_path = self.full_repo_path(ITEM_SETTINGS_FILE);
        let items_bytes = run_git(
            &["--git-dir", &repo, "show", &format!("{oid}:{items_path}")],
            Some(&self.root),
            None,
            &self.env_refs(),
        )?;
        let items: Option<Vec<String>> = if items_bytes.status.success() {
            Some(parse_item_settings(&items_bytes.stdout)?)
        } else {
            None
        };
        let scope_names = items.clone().unwrap_or_default();
        let scope_set: std::collections::HashSet<String> = scope_names.iter().cloned().collect();
        let commit_ms = self.commit_time_ms(&oid);
        let mut unreadable = Vec::new();
        let mut pending: Vec<(String, String)> = Vec::new();
        self.last_oids.clear();
        for chunk in tree.split(|b| *b == 0) {
            if chunk.is_empty() {
                continue;
            }
            let Some(tab) = chunk.iter().position(|b| *b == b'\t') else {
                continue;
            };
            let meta = String::from_utf8_lossy(&chunk[..tab]);
            let raw_path = String::from_utf8_lossy(&chunk[tab + 1..]).to_string();
            let mut parts = meta.split_whitespace();
            let mode = parts.next().unwrap_or("");
            let kind = parts.next().unwrap_or("");
            let blob_oid = parts.next().unwrap_or("");
            let rel = if let Some(prefix) = &self.config.path {
                let Some(rest) = raw_path.strip_prefix(&format!("{prefix}/")) else {
                    continue;
                };
                rest.to_string()
            } else {
                raw_path.clone()
            };
            if rel == ITEM_SETTINGS_FILE {
                continue;
            }
            if !valid_path(&rel) {
                if item_of_path(&rel).is_some() {
                    unreadable.push(rel);
                }
                continue;
            }
            let item = item_of_path(&rel).unwrap_or_default();
            if !scope_set.contains(&item) {
                continue;
            }
            if kind != "blob" || !matches!(mode, "100644" | "100755") {
                unreadable.push(rel);
                continue;
            }
            pending.push((rel, blob_oid.to_string()));
        }
        let blob_oids: Vec<String> = pending.iter().map(|(_, oid)| oid.clone()).collect();
        let blobs = self.cat_file_blobs(&blob_oids)?;
        let mut entries = Vec::with_capacity(pending.len());
        for ((rel, blob_oid), bytes) in pending.into_iter().zip(blobs) {
            let Some(bytes) = bytes else {
                unreadable.push(rel);
                continue;
            };
            let hash = fnv_hex(&bytes);
            self.last_oids.insert(rel.clone(), blob_oid);
            entries.push(json!({
                "path": rel,
                "size": bytes.len() as u64,
                "mtime": commit_ms,
                "hash": hash,
            }));
        }
        entries.sort_by(|a, b| {
            a.get("path")
                .and_then(|v| v.as_str())
                .cmp(&b.get("path").and_then(|v| v.as_str()))
        });
        let value = json!({
            "revision": oid,
            "entries": entries,
            "unreadable": unreadable,
            "scope": scope_names,
        });
        self.last_revision = oid;
        self.last_scope = Some(scope_names);
        self.last_head_json = Some(value.clone());
        Ok(value)
    }

    fn fetch(&self, paths: Option<&[String]>, revision: &str) -> Result<Value, String> {
        let _ = revision;
        let list: Vec<String> = match paths {
            Some(p) => p.to_vec(),
            None => {
                let mut keys: Vec<String> = self.last_oids.keys().cloned().collect();
                keys.sort();
                keys
            }
        };
        let mut oids = Vec::with_capacity(list.len());
        for path in &list {
            let Some(oid) = self.last_oids.get(path) else {
                return Err(format!("remote path `{path}` was not in the listed revision"));
            };
            oids.push(oid.clone());
        }
        let blobs = self.cat_file_blobs(&oids)?;
        let mut out = Vec::with_capacity(list.len());
        for (path, bytes) in list.into_iter().zip(blobs) {
            let bytes = bytes.ok_or_else(|| format!("remote blob for `{path}` is missing"))?;
            out.push(json!({"path": path, "bytes": bytes, "mtime": 0}));
        }
        Ok(Value::Array(out))
    }

    fn build_and_push(
        &mut self,
        expected_revision: &str,
        puts: &[(String, Vec<u8>)],
        deletes: &[String],
    ) -> Result<Value, String> {
        let repo = self.repo.to_string_lossy().to_string();
        let root = self.root.clone();
        let prefix = self.config.path.clone();
        let remote = self.config.remote.clone();
        let branch = self.config.branch.clone();
        let index = self
            .cache_dir
            .join(format!("index.tarpi-{}-{}", std::process::id(), expected_revision.len()));
        let _ = std::fs::remove_file(&index);
        let index_str = index.to_string_lossy().to_string();
        let blob_dir = self.cache_dir.join(format!(
            "blobs-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let mut envs = self.env_refs();
        envs.push(("GIT_INDEX_FILE", index_str.as_str()));
        let mut pushed_oids: Vec<(String, String)> = Vec::new();
        let full_path = |rel: &str| match &prefix {
            Some(p) => format!("{p}/{rel}"),
            None => rel.to_string(),
        };
        let result = (|| -> Result<Value, String> {
            if expected_revision.is_empty() {
                run_git_ok(&["--git-dir", &repo, "read-tree", "--empty"], Some(&root), None, &envs)?;
            } else {
                run_git_ok(&["--git-dir", &repo, "read-tree", expected_revision], Some(&root), None, &envs)?;
            }
            let mut index_info = String::new();
            if !puts.is_empty() {
                std::fs::create_dir_all(&blob_dir)
                    .map_err(|e| format!("create blob staging dir: {e}"))?;
                let mut blob_paths = String::new();
                for (i, (_, bytes)) in puts.iter().enumerate() {
                    let path = blob_dir.join(format!("blob-{i}"));
                    std::fs::write(&path, bytes)
                        .map_err(|e| format!("write blob staging file: {e}"))?;
                    blob_paths.push_str(path.to_string_lossy().as_ref());
                    blob_paths.push('\n');
                }
                let hashed = run_git_ok(
                    &["--git-dir", &repo, "hash-object", "-w", "--stdin-paths"],
                    Some(&root),
                    Some(blob_paths.as_bytes()),
                    &envs,
                )?;
                let oids: Vec<String> = String::from_utf8_lossy(&hashed)
                    .lines()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                if oids.len() != puts.len() {
                    return Err("git hash-object returned unexpected object count".into());
                }
                for ((rel, _), oid) in puts.iter().zip(oids) {
                    pushed_oids.push((rel.clone(), oid.clone()));
                    index_info.push_str(&format!(
                        "100644 {oid}\t{}\n",
                        full_path(rel)
                    ));
                }
            }
            if !deletes.is_empty() {
                let zero = "0".repeat(if expected_revision.len() == 64 { 64 } else { 40 });
                for rel in deletes {
                    index_info.push_str(&format!("0 {zero}\t{}\n", full_path(rel)));
                }
            }
            if !index_info.is_empty() {
                run_git_ok(
                    &["--git-dir", &repo, "update-index", "--index-info"],
                    Some(&root),
                    Some(index_info.as_bytes()),
                    &envs,
                )?;
            }
            let tree = String::from_utf8_lossy(&run_git_ok(
                &["--git-dir", &repo, "write-tree"],
                Some(&root),
                None,
                &envs,
            )?)
            .trim()
            .to_string();
            let message = format!("tarpi sync: {} file(s)", puts.len() + deletes.len());
            let mut commit_args: Vec<String> = vec![
                "--git-dir".into(),
                repo.clone(),
                "commit-tree".into(),
                tree,
            ];
            if !expected_revision.is_empty() {
                commit_args.push("-p".into());
                commit_args.push(expected_revision.to_string());
            }
            commit_args.push("-m".into());
            commit_args.push(message);
            let strs: Vec<&str> = commit_args.iter().map(String::as_str).collect();
            let ident = [
                ("GIT_AUTHOR_NAME", "tarpi"),
                ("GIT_AUTHOR_EMAIL", "tarpi@localhost"),
                ("GIT_COMMITTER_NAME", "tarpi"),
                ("GIT_COMMITTER_EMAIL", "tarpi@localhost"),
            ];
            let mut cenv: Vec<(&str, &str)> = envs.clone();
            cenv.extend_from_slice(&ident);
            let commit = String::from_utf8_lossy(&run_git_ok(
                &strs,
                Some(&root),
                None,
                &cenv,
            )?)
            .trim()
            .to_string();
            if commit.is_empty() {
                return Err("git commit-tree returned no commit".into());
            }
            let refspec = format!("{commit}:refs/heads/{branch}");
            let out = run_git(
                &["--git-dir", &repo, "push", "--quiet", "--no-verify", &remote, &refspec],
                Some(&root),
                None,
                &envs,
            )?;
            if out.status.success() {
                run_git_ok(
                    &["--git-dir", &repo, "update-ref", "refs/tarpi/remote", &commit],
                    Some(&root),
                    None,
                    &envs,
                )?;
                let revision = self
                    .trim_history(&commit)?
                    .unwrap_or_else(|| commit.clone());
                return Ok(json!({"outcome": "committed", "revision": revision}));
            }
            let text = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            if is_non_fast_forward(&text) {
                let current = ls_remote_head_raw(&remote, &branch, &root, &envs).ok().flatten().unwrap_or_default();
                return Ok(json!({"outcome": "conflict", "revision": current}));
            }
            Ok(json!({
                "outcome": "failed",
                "retryable": false,
                "message": format!("git push to {} failed: {}", redact_remote(&remote), redact_remote(text.trim()))
            }))
        })();
        let _ = std::fs::remove_file(&index);
        let _ = std::fs::remove_dir_all(&blob_dir);
        if let Ok(v) = &result {
            if v.get("outcome").and_then(|x| x.as_str()) == Some("committed") {
                if let Some(rev) = v.get("revision").and_then(|x| x.as_str()) {
                    self.last_revision = rev.to_string();
                    let touches_settings =
                        puts.iter().any(|(p, _)| p == ITEM_SETTINGS_FILE)
                            || deletes.iter().any(|p| p == ITEM_SETTINGS_FILE);
                    if touches_settings {
                        self.last_head_json = None;
                    } else if let Some(cached) = self.last_head_json.clone() {
                        if cached.get("revision").and_then(|x| x.as_str()) == Some(expected_revision) {
                            let now_ms = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_millis() as u64)
                                .unwrap_or(0);
                            let deleted: std::collections::HashSet<&str> =
                                deletes.iter().map(String::as_str).collect();
                            let mut entries: Vec<Value> = cached
                                .get("entries")
                                .and_then(|e| e.as_array())
                                .map(|arr| {
                                    arr.iter()
                                        .filter(|e| {
                                            !e.get("path")
                                                .and_then(|p| p.as_str())
                                                .is_some_and(|p| deleted.contains(p))
                                        })
                                        .cloned()
                                        .collect()
                                })
                                .unwrap_or_default();
                            for (path, bytes) in puts {
                                entries.retain(|e| e.get("path").and_then(|p| p.as_str()) != Some(path.as_str()));
                                entries.push(json!({
                                    "path": path,
                                    "size": bytes.len() as u64,
                                    "mtime": now_ms,
                                    "hash": fnv_hex(bytes),
                                }));
                            }
                            entries.sort_by(|a, b| {
                                a.get("path")
                                    .and_then(|v| v.as_str())
                                    .cmp(&b.get("path").and_then(|v| v.as_str()))
                            });
                            for (path, oid) in &pushed_oids {
                                self.last_oids.insert(path.clone(), oid.clone());
                            }
                            for path in deletes {
                                self.last_oids.remove(path);
                            }
                            let unreadable: Vec<Value> = cached
                                .get("unreadable")
                                .and_then(|u| u.as_array())
                                .map(|arr| {
                                    arr.iter()
                                        .filter(|u| {
                                            u.as_str().is_some_and(|p| {
                                                !deleted.contains(p)
                                                    && !puts.iter().any(|(pp, _)| pp == p)
                                            })
                                        })
                                        .cloned()
                                        .collect()
                                })
                                .unwrap_or_default();
                            let mut updated = cached;
                            updated["revision"] = json!(rev);
                            updated["entries"] = Value::Array(entries);
                            updated["unreadable"] = Value::Array(unreadable);
                            self.last_head_json = Some(updated);
                        } else {
                            self.last_head_json = None;
                        }
                    }
                }
            }
        }
        result
    }

    fn commit(
        &mut self,
        expected_revision: &str,
        puts: &[(String, Vec<u8>)],
        deletes: &[String],
    ) -> Result<Value, String> {
        let current = self.ls_remote_head()?.unwrap_or_default();
        if current != expected_revision {
            return Ok(json!({"outcome": "conflict", "revision": current}));
        }
        if puts.is_empty() && deletes.is_empty() {
            return Ok(json!({"outcome": "committed", "revision": current}));
        }
        if !expected_revision.is_empty() && !self.has_local_commit(expected_revision) {
            let _ = self.fetch_tip(expected_revision)?;
        }
        self.build_and_push(expected_revision, puts, deletes)
    }

    fn set_scope(&mut self, scope: &[String]) -> Result<Value, String> {
        let mut names: Vec<String> = scope.to_vec();
        names.sort();
        names.dedup();
        let text = if names.is_empty() {
            String::new()
        } else {
            format!("{}\n", names.join("\n"))
        };
        let puts = vec![(ITEM_SETTINGS_FILE.to_string(), text.into_bytes())];
        for _ in 0..3 {
            let head = self.fetch_head()?.unwrap_or_default();
            match self.build_and_push(&head, &puts, &[])? {
                v if v.get("outcome").and_then(|x| x.as_str()) == Some("committed") => {
                    self.last_scope = Some(names.clone());
                    return Ok(json!({"ok": true, "revision": v.get("revision")}));
                }
                v if v.get("outcome").and_then(|x| x.as_str()) == Some("conflict") => continue,
                v => return Err(format!("saving .item-settings failed: {v}")),
            }
        }
        Err("saving .item-settings kept racing with another device".into())
    }
}

struct GitPlugin {
    next_session: u64,
    sessions: HashMap<String, GitSession>,
}

impl GitPlugin {
    fn cache_dir_for(local: &Path, data_root: &Path) -> PathBuf {
        if data_root == local {
            local.join("remote").join("git")
        } else {
            let key = fnv_hex(data_root.to_string_lossy().as_bytes());
            local.join("remote").join(format!("git-{key}"))
        }
    }

    fn auth_env(cfg: &GitConfig, cache_dir: &Path) -> Result<(Vec<(String, String)>, Option<PathBuf>), String> {
        let mut env = Vec::new();
        let mut askpass = None;
        match cfg.auth.as_str() {
            "ssh" => {
                env.push(("GIT_SSH_COMMAND".into(), "ssh -o BatchMode=yes".into()));
            }
            "token" => {
                let var = cfg.token_env.clone().unwrap_or_else(|| "TARPI_GIT_TOKEN".into());
                if std::env::var(&var).is_err() {
                    return Err(format!(
                        "sync.git.auth: token environment variable `{var}` is not set"
                    ));
                }
                std::fs::create_dir_all(cache_dir).ok();
                let script = cache_dir.join("askpass.sh");
                let body = format!("#!/bin/sh\nprintf '%s\\n' \"${var}\"\n");
                std::fs::write(&script, body)
                    .map_err(|e| format!("writing git askpass helper: {e}"))?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700));
                }
                let script_str = script.to_string_lossy().to_string();
                env.push(("GIT_ASKPASS".into(), script_str));
                env.push(("GIT_ASKPASS_REQUIRE".into(), "force".into()));
                env.push(("GIT_TERMINAL_PROMPT".into(), "0".into()));
                askpass = Some(script);
            }
            "helper" => {
                env.push(("GIT_TERMINAL_PROMPT".into(), "0".into()));
            }
            _ => {}
        }
        Ok((env, askpass))
    }
}

impl Plugin for GitPlugin {
    const ID: &'static str = "dev.qxb3.tarpi-git-sync";
    const VERSION: &'static str = "0.3.0";

    fn new() -> Self {
        Self {
            next_session: 0,
            sessions: HashMap::new(),
        }
    }

    fn init(&mut self, api: &mut Api) -> PluginResult<()> {
        api.register(Registration::SyncProvider(SyncProviderRegistration {
            id: "git".into(),
            label: "Git".into(),
            description: "Git repository sync provider (Git CLI, auth, remote tree, .item-settings)".into(),
            capabilities: SyncCapabilities {
                set_scope: true,
                status: true,
                pull: true,
                push: true,
            },
            config_keys: json!({
                "type": "object",
                "required": ["remote"],
                "properties": {
                    "remote": {"type": "string"},
                    "branch": {"type": "string", "default": "main"},
                    "path": {"type": "string"},
                    "auth": {"type": "string", "enum": ["auto", "ssh", "token", "helper"]},
                    "token_env": {"type": "string"},
                    "clean_api_keys": {"type": "boolean"},
                    "interval_secs": {"type": "integer"},
                    "max_git_history": {"type": "integer", "minimum": 0, "default": DEFAULT_MAX_GIT_HISTORY}
                }
            }),
        }));
        Ok(())
    }

    fn worker(&mut self, _api: &mut Api, op: &str, input: Value) -> PluginResult<Value> {
        match op {
            "sync.prepare" => {
                let config = input.get("config").cloned().unwrap_or(json!({}));
                let cfg = parse_config(&config)?;
                let purpose = input.get("purpose").and_then(|v| v.as_str()).unwrap_or("");
                let paths = paths_map(&input);
                let workspace_key = if purpose == "connect" {
                    let id = format!(
                        "{}\n{}\n{}",
                        cfg.remote.trim(),
                        cfg.branch,
                        cfg.path.as_deref().unwrap_or("")
                    );
                    format!("git-{}", fnv_hex(id.as_bytes()))
                } else if let Some(data_root) = paths.get("data_root") {
                    let local = paths.get("local").cloned().unwrap_or_default();
                    let root = PathBuf::from(data_root);
                    if root == PathBuf::from(&local) {
                        "git".to_string()
                    } else {
                        format!("git-{}", fnv_hex(data_root.as_bytes()))
                    }
                } else {
                    "git".to_string()
                };
                Ok(json!({
                    "workspace_key": workspace_key,
                    "warnings": if cfg.clean_api_keys { Vec::<String>::new() } else { vec!["sync.git.clean_api_keys is false: raw API keys in api.yaml/embeddings.yaml are synced into the repository".to_string()] },
                    "writable_scope": null
                }))
            }
            "sync.open" => {
                let config = input.get("config").cloned().unwrap_or(json!({}));
                let cfg = parse_config(&config)?;
                let paths = paths_map(&input);
                let local = paths
                    .get("local")
                    .map(PathBuf::from)
                    .ok_or("sync.open: missing local path")?;
                let data_root = paths
                    .get("data_root")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| local.clone());
                let cache_dir = Self::cache_dir_for(&local, &data_root);
                std::fs::create_dir_all(&cache_dir).map_err(|e| format!("creating Git cache: {e}"))?;
                std::fs::create_dir_all(&data_root).map_err(|e| format!("creating data root: {e}"))?;
                let repo = cache_dir.join("repo.git");
                if !repo.exists() {
                    run_git_ok(&["init", "--bare", "--quiet", repo.to_string_lossy().as_ref()], None, None, &[])?;
                }
                let (env_vec, askpass) = Self::auth_env(&cfg, &cache_dir)?;
                self.next_session += 1;
                let token = format!("git-session-{}", self.next_session);
                self.sessions.insert(
                    token.clone(),
                    GitSession {
                        config: cfg.clone(),
                        root: data_root,
                        cache_dir: cache_dir.clone(),
                        repo,
                        env: env_vec,
                        _askpass: askpass,
                        last_oids: HashMap::new(),
                        last_revision: String::new(),
                        last_scope: None,
                        last_head_json: None,
                    },
                );
                Ok(json!({
                    "session_token": token,
                    "capabilities": {"set_scope": true, "status": true, "pull": true, "push": true},
                    "interval_secs": cfg.interval_secs,
                    "clean_api_keys": cfg.clean_api_keys,
                    "state_dir": cache_dir.to_string_lossy(),
                }))
            }
            "sync.head" => {
                let token = input.get("session_token").and_then(|v| v.as_str()).unwrap_or("");
                let session = self.sessions.get_mut(token).ok_or("unknown Git session token")?;
                session.head()
            }
            "sync.fetch" => {
                let token = input.get("session_token").and_then(|v| v.as_str()).unwrap_or("");
                let session = self.sessions.get(token).ok_or("unknown Git session token")?;
                let revision = input.get("revision").and_then(|v| v.as_str()).unwrap_or("");
                let paths: Option<Vec<String>> = input
                    .get("paths")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect());
                session.fetch(paths.as_deref(), revision)
            }
            "sync.commit" => {
                let token = input.get("session_token").and_then(|v| v.as_str()).unwrap_or("");
                let session = self.sessions.get_mut(token).ok_or("unknown Git session token")?;
                let expected = input.get("expected_revision").and_then(|v| v.as_str()).unwrap_or("");
                let puts: Vec<(String, Vec<u8>)> = input
                    .get("puts")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|p| {
                                let path = p.get("path")?.as_str()?.to_string();
                                let bytes: Vec<u8> = p
                                    .get("bytes")?
                                    .as_array()?
                                    .iter()
                                    .filter_map(|b| b.as_u64().map(|n| n as u8))
                                    .collect();
                                Some((path, bytes))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let deletes: Vec<String> = input
                    .get("deletes")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                session.commit(expected, &puts, &deletes)
            }
            "sync.set_scope" => {
                let token = input.get("session_token").and_then(|v| v.as_str()).unwrap_or("");
                let session = self.sessions.get_mut(token).ok_or("unknown Git session token")?;
                let scope: Vec<String> = input
                    .get("scope")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                session.set_scope(&scope)
            }
            "sync.status" => {
                let token = input.get("session_token").and_then(|v| v.as_str()).unwrap_or("");
                let session = self.sessions.get(token).ok_or("unknown Git session token")?;
                let head = session.ls_remote_head().unwrap_or(None);
                let mut lines = vec![
                    format!("git: {} (branch {})", redact_remote(&session.config.remote), session.config.branch),
                ];
                if let Some(prefix) = &session.config.path {
                    lines.push(format!("path: {prefix}"));
                }
                if let Some(ref h) = head {
                    let short: String = h.chars().take(12).collect();
                    lines.push(format!("last commit: {short}"));
                } else {
                    lines.push("last commit: (remote branch not created yet)".into());
                }
                Ok(json!({"lines": lines, "details": {"remote": redact_remote(&session.config.remote), "branch": session.config.branch, "revision": head}}))
            }
            "sync.close" => {
                let token = input.get("session_token").and_then(|v| v.as_str()).unwrap_or("");
                self.sessions.remove(token);
                Ok(json!({"ok": true}))
            }
            other => Err(format!("dev.qxb3.tarpi-git-sync does not implement worker op `{other}`")),
        }
    }

    fn deactivate(&mut self, _api: &mut Api) -> PluginResult<()> {
        self.sessions.clear();
        Ok(())
    }

    fn shutdown(&mut self, _api: &mut Api) -> PluginResult<()> {
        self.sessions.clear();
        Ok(())
    }
}

export!(GitPlugin);

#[cfg(test)]
mod tests {
    use super::*;

    fn api() -> Api {
        Api::from_host(std::ptr::null(), "dev.qxb3.tarpi-git-sync", true)
    }

    fn git(args: &[&str], cwd: &Path) {
        let out = Command::new("git").args(args).current_dir(cwd).output().unwrap();
        assert!(out.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    fn provider_roundtrip_prefix_conflict_fetch_and_status() {
        let base = std::env::temp_dir().join(format!(
            "tarpi-git-plugin-test-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let remote = base.join("remote.git");
        let local = base.join("local");
        let data = base.join("data");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&remote).unwrap();
        git(&["init", "--bare", "-q"], &remote);
        let remote_s = format!("file://{}", remote.display());
        let cfg = json!({"remote": remote_s, "branch": "data", "path": "/prefix", "auth": "auto"});
        let paths = json!({"local": local, "data_root": data});
        let mut p = GitPlugin::new();
        let mut a = api();
        let prep = p.worker(&mut a, "sync.prepare", json!({"config": cfg, "paths": paths, "purpose": "sync"})).unwrap();
        assert!(prep["workspace_key"].as_str().unwrap().starts_with("git-"));
        let open = p.worker(&mut a, "sync.open", json!({"config": cfg, "paths": {"local": local, "data_root": data, "workspace": base.join("ws")}, "workspace_key": prep["workspace_key"]})).unwrap();
        let token = open["session_token"].as_str().unwrap().to_string();
        let head0 = p.worker(&mut a, "sync.head", json!({"session_token": token})).unwrap();
        assert_eq!(head0["revision"], "");
        // Missing .item-settings selects nothing (matches legacy Git behavior).
        p.worker(&mut a, "sync.set_scope", json!({"session_token": token, "scope": ["api"]})).unwrap();
        let head_base = p.worker(&mut a, "sync.head", json!({"session_token": token})).unwrap();
        let base_rev = head_base["revision"].as_str().unwrap().to_string();
        let commit = p.worker(&mut a, "sync.commit", json!({
            "session_token": token, "expected_revision": base_rev,
            "puts": [{"path": "api.yaml", "bytes": b"active: x\n".to_vec(), "mtime": 0}],
            "deletes": []
        })).unwrap();
        assert_eq!(commit["outcome"], "committed");
        let rev1 = commit["revision"].as_str().unwrap().to_string();
        // Stale expected revision yields a conflict, not a lost update.
        let conflict = p.worker(&mut a, "sync.commit", json!({
            "session_token": token, "expected_revision": "",
            "puts": [{"path": "api.yaml", "bytes": b"active: y\n".to_vec(), "mtime": 0}],
            "deletes": []
        })).unwrap();
        assert_eq!(conflict["outcome"], "conflict");
        let head = p.worker(&mut a, "sync.head", json!({"session_token": token})).unwrap();
        assert_eq!(head["revision"], rev1);
        let entries = head["entries"].as_array().unwrap();
        assert!(entries.iter().any(|e| e["path"] == "api.yaml"));
        let fetched = p.worker(&mut a, "sync.fetch", json!({"session_token": token, "revision": rev1, "paths": ["api.yaml"]})).unwrap();
        let arr = fetched.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        let bytes: Vec<u8> = arr[0]["bytes"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u8).collect();
        assert_eq!(bytes, b"active: x\n");
        // Prefix is honored in repository, hidden in virtual paths.
        let tree = Command::new("git").args(["--git-dir", remote.to_str().unwrap(), "ls-tree", "-r", "--name-only", "refs/heads/data"]).output().unwrap();
        let tree = String::from_utf8_lossy(&tree.stdout);
        assert!(tree.contains("prefix/api.yaml"), "{tree}");
        // set_scope writes .item-settings and read-head hides it.
        p.worker(&mut a, "sync.set_scope", json!({"session_token": token, "scope": ["chat", "config"]})).unwrap();
        let head2 = p.worker(&mut a, "sync.head", json!({"session_token": token})).unwrap();
        assert_eq!(head2["scope"], json!(["chat", "config"]));
        assert!(!head2["entries"].as_array().unwrap().iter().any(|e| e["path"] == ".item-settings"));
        let status = p.worker(&mut a, "sync.status", json!({"session_token": token})).unwrap();
        assert!(status["lines"].as_array().unwrap().iter().any(|l| l.as_str().unwrap().contains("branch data")));
        p.worker(&mut a, "sync.close", json!({"session_token": token})).unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn auth_config_errors_and_cache_adoption() {
        let remote = std::env::temp_dir().join(format!("tarpi-git-auth-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&remote);
        std::fs::create_dir_all(&remote).unwrap();
        git(&["init", "--bare", "-q"], &remote);
        let cfg = json!({"remote": format!("file://{}", remote.display())});
        let mut p = GitPlugin::new();
        let mut a = api();
        let local = remote.join("local");
        let data = remote.join("data");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        // Cache adoption: old default data_root == local uses the legacy `git` key.
        let prep = p.worker(&mut a, "sync.prepare", json!({"config": cfg, "paths": {"local": local, "data_root": local}, "purpose": "sync"})).unwrap();
        assert_eq!(prep["workspace_key"], "git");
        // Missing token env fails before touching the network.
        let bad = json!({"remote": "https://example.invalid/r.git", "auth": "token", "token_env": "TARPI_TEST_MISSING_TOKEN_XYZ"});
        let err = p.worker(&mut a, "sync.open", json!({"config": bad, "paths": {"local": local, "data_root": data}, "workspace_key": "git-x"})).unwrap_err();
        assert!(err.contains("TARPI_TEST_MISSING_TOKEN_XYZ"), "{err}");
        // Auth/remote mismatches rejected by config parsing.
        assert!(parse_config(&json!({"remote":"https://x/y","auth":"ssh"})).is_err());
        assert!(parse_config(&json!({"remote":"git@x:y","auth":"token"})).is_err());
        assert!(parse_config(&json!({"remote":"x","branch":"bad branch"})).is_err());
        let _ = std::fs::remove_dir_all(&remote);
    }

    #[test]
    fn config_validation_and_paths() {
        let cfg = parse_config(&json!({"remote": "file:///tmp/repo"})).unwrap();
        assert_eq!(cfg.branch, "main");
        assert!(cfg.clean_api_keys);
        assert_eq!(cfg.max_git_history, DEFAULT_MAX_GIT_HISTORY);
        assert_eq!(parse_config(&json!({"remote": "x", "max_git_history": 0})).unwrap().max_git_history, 0);
        assert_eq!(parse_config(&json!({"remote": "x", "max_git_history": 42})).unwrap().max_git_history, 42);
        assert!(parse_config(&json!({})).is_err());
        assert!(parse_config(&json!({"remote": "x", "branch": "bad branch"})).is_err());
        assert!(parse_config(&json!({"remote": "https://u:p@example.com/r.git"})).is_err());
        assert!(parse_config(&json!({"remote": "https://example.com/r.git", "auth": "token", "token_env": "OK_ENV"})).is_ok());
        assert_eq!(item_of_path("chats/A/A01.jsonl").as_deref(), Some("chat"));
        assert_eq!(item_of_path("plugins/dev.x/sync/data/a.json").as_deref(), Some("x.dev.x.data"));
        assert!(valid_path("api.yaml"));
        assert!(!valid_path("../x"));
        assert_eq!(fnv_hex(b""), "cbf29ce484222325");
    }

    fn unique_base(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "tarpi-git-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    fn open_git_session(
        p: &mut GitPlugin,
        a: &mut Api,
        base: &Path,
        remote: &Path,
        max_git_history: u64,
    ) -> (String, std::path::PathBuf, std::path::PathBuf) {
        let local = base.join("local");
        let data = base.join("data");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let cfg = json!({
            "remote": format!("file://{}", remote.display()),
            "branch": "main",
            "auth": "auto",
            "max_git_history": max_git_history
        });
        let paths = json!({"local": local, "data_root": data});
        let prep = p
            .worker(
                a,
                "sync.prepare",
                json!({"config": cfg, "paths": paths, "purpose": "sync"}),
            )
            .unwrap();
        let open = p
            .worker(
                a,
                "sync.open",
                json!({"config": cfg, "paths": {"local": local, "data_root": data, "workspace": base.join("ws")}, "workspace_key": prep["workspace_key"]}),
            )
            .unwrap();
        (open["session_token"].as_str().unwrap().to_string(), local, data)
    }

    fn commit_file(
        p: &mut GitPlugin,
        a: &mut Api,
        token: &str,
        expected: &str,
        path: &str,
        bytes: Vec<u8>,
    ) -> String {
        let res = p
            .worker(
                a,
                "sync.commit",
                json!({
                    "session_token": token,
                    "expected_revision": expected,
                    "puts": [{"path": path, "bytes": bytes, "mtime": 0}],
                    "deletes": []
                }),
            )
            .unwrap_or_else(|e| panic!("sync.commit {path}: {e}"));
        assert_eq!(res["outcome"], "committed", "{res}");
        res["revision"].as_str().unwrap().to_string()
    }

    fn git_stdout(remote: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("--git-dir")
            .arg(remote)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    #[test]
    #[ignore = "performance benchmark"]
    fn many_files_benchmark() {
        let base = unique_base("manyfiles");
        let remote = base.join("remote.git");
        std::fs::create_dir_all(&remote).unwrap();
        git(&["init", "--bare", "-q"], &remote);
        let mut p = GitPlugin::new();
        let mut a = api();
        let (token, _local, _data) = open_git_session(&mut p, &mut a, &base, &remote, 0);
        p.worker(&mut a, "sync.head", json!({"session_token": token})).unwrap();
        p.worker(&mut a, "sync.set_scope", json!({"session_token": token, "scope": ["chat"]})).unwrap();
        let rev0 = p.worker(&mut a, "sync.head", json!({"session_token": token})).unwrap()["revision"]
            .as_str()
            .unwrap()
            .to_string();
        let n = 120usize;
        let puts: Vec<Value> = (0..n)
            .map(|i| json!({
                "path": format!("characters/c{i:03}.json"),
                "bytes": vec![b'x'; 1024],
                "mtime": 0
            }))
            .collect();
        let started = Instant::now();
        let commit = p
            .worker(
                &mut a,
                "sync.commit",
                json!({"session_token": token, "expected_revision": rev0, "puts": puts, "deletes": []}),
            )
            .unwrap();
        let commit_ms = started.elapsed().as_millis();
        assert_eq!(commit["outcome"], "committed", "{commit}");
        let rev1 = commit["revision"].as_str().unwrap().to_string();
        let started = Instant::now();
        let head = p.worker(&mut a, "sync.head", json!({"session_token": token})).unwrap();
        let head_ms = started.elapsed().as_millis();
        assert_eq!(head["entries"].as_array().unwrap().len(), n);
        let paths: Vec<String> = (0..n).map(|i| format!("characters/c{i:03}.json")).collect();
        let started = Instant::now();
        let fetched = p
            .worker(
                &mut a,
                "sync.fetch",
                json!({"session_token": token, "revision": rev1, "paths": paths}),
            )
            .unwrap();
        let fetch_ms = started.elapsed().as_millis();
        assert_eq!(fetched.as_array().unwrap().len(), n);
        let started = Instant::now();
        let head2 = p.worker(&mut a, "sync.head", json!({"session_token": token})).unwrap();
        let head2_ms = started.elapsed().as_millis();
        assert_eq!(head2["revision"], rev1);
        // Cold head on a fresh session (no in-memory tree cache).
        let mut p2 = GitPlugin::new();
        let mut a2 = api();
        let (token2, _l2, _d2) = open_git_session(&mut p2, &mut a2, &base, &remote, 0);
        let started = Instant::now();
        let cold = p2.worker(&mut a2, "sync.head", json!({"session_token": token2})).unwrap();
        let cold_head_ms = started.elapsed().as_millis();
        assert_eq!(cold["entries"].as_array().unwrap().len(), n);
        assert_eq!(cold["scope"], json!(["chat"]));
        eprintln!(
            "BENCH many_files n={n}: commit={commit_ms}ms head={head_ms}ms fetch={fetch_ms}ms unchanged_head={head2_ms}ms cold_head={cold_head_ms}ms"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn large_blob_head_and_fetch_do_not_deadlock() {
        let base = unique_base("largeblob");
        let remote = base.join("remote.git");
        std::fs::create_dir_all(&remote).unwrap();
        git(&["init", "--bare", "-q"], &remote);
        let mut p = GitPlugin::new();
        let mut a = api();
        let (token, _local, _data) = open_git_session(&mut p, &mut a, &base, &remote, 0);
        p.worker(&mut a, "sync.head", json!({"session_token": token}))
            .unwrap();
        p.worker(&mut a, "sync.set_scope", json!({"session_token": token, "scope": ["chat"]}))
            .unwrap();
        let head = p
            .worker(&mut a, "sync.head", json!({"session_token": token}))
            .unwrap();
        let mut rev = head["revision"].as_str().unwrap().to_string();
        let blob: Vec<u8> = (0..200_000).map(|i| (i % 251) as u8).collect();
        let started = Instant::now();
        rev = commit_file(&mut p, &mut a, &token, &rev, "characters/big.png", blob.clone());
        let head = p
            .worker(&mut a, "sync.head", json!({"session_token": token}))
            .unwrap();
        assert_eq!(head["revision"], rev);
        let fetched = p
            .worker(
                &mut a,
                "sync.fetch",
                json!({"session_token": token, "revision": rev, "paths": ["characters/big.png"]}),
            )
            .unwrap();
        let bytes: Vec<u8> = fetched[0]["bytes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap() as u8)
            .collect();
        assert_eq!(bytes, blob);
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "large blob round took {:?}",
            started.elapsed()
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn max_git_history_trims_remote_and_zero_disables() {
        let base = unique_base("history");
        let remote = base.join("remote.git");
        std::fs::create_dir_all(&remote).unwrap();
        git(&["init", "--bare", "-q"], &remote);
        let mut p = GitPlugin::new();
        let mut a = api();
        let (token, _local, _data) = open_git_session(&mut p, &mut a, &base, &remote, 3);
        p.worker(&mut a, "sync.head", json!({"session_token": token}))
            .unwrap();
        p.worker(&mut a, "sync.set_scope", json!({"session_token": token, "scope": ["api"]}))
            .unwrap();
        let mut rev = p
            .worker(&mut a, "sync.head", json!({"session_token": token}))
            .unwrap()["revision"]
            .as_str()
            .unwrap()
            .to_string();
        for i in 0..5 {
            rev = commit_file(
                &mut p,
                &mut a,
                &token,
                &rev,
                "api.yaml",
                format!("version: {i}\n").into_bytes(),
            );
        }
        let count = git_stdout(&remote, &["rev-list", "--count", "refs/heads/main"]);
        assert_eq!(count, "3", "history capped at max_git_history");
        let content = git_stdout(&remote, &["show", "refs/heads/main:api.yaml"]);
        assert_eq!(content, "version: 4");
        let settings = git_stdout(&remote, &["show", "refs/heads/main:.item-settings"]);
        assert_eq!(settings, "api");

        // An existing over-limit history is trimmed on head as well.
        let base2 = unique_base("history-head");
        let remote2 = base2.join("remote.git");
        std::fs::create_dir_all(&remote2).unwrap();
        git(&["init", "--bare", "-q"], &remote2);
        let mut p2 = GitPlugin::new();
        let mut a2 = api();
        let (token2, _l2, _d2) = open_git_session(&mut p2, &mut a2, &base2, &remote2, 0);
        let mut rev2 = p2
            .worker(&mut a2, "sync.head", json!({"session_token": token2}))
            .unwrap()["revision"]
            .as_str()
            .unwrap()
            .to_string();
        for i in 0..4 {
            rev2 = commit_file(
                &mut p2,
                &mut a2,
                &token2,
                &rev2,
                "api.yaml",
                format!("old: {i}\n").into_bytes(),
            );
        }
        assert_eq!(git_stdout(&remote2, &["rev-list", "--count", "refs/heads/main"]), "4");
        let mut p3 = GitPlugin::new();
        let mut a3 = api();
        let (token3, _l3, _d3) = open_git_session(&mut p3, &mut a3, &base2, &remote2, 2);
        let head = p3
            .worker(&mut a3, "sync.head", json!({"session_token": token3}))
            .unwrap();
        assert_eq!(git_stdout(&remote2, &["rev-list", "--count", "refs/heads/main"]), "2");
        assert_eq!(git_stdout(&remote2, &["show", "refs/heads/main:api.yaml"]), "old: 3");
        assert!(!head["revision"].as_str().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&base2);
    }
}
