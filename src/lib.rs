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
    if let Some(data) = stdin {
        if let Some(mut sin) = child.stdin.take() {
            let _ = sin.write_all(data);
        }
    }
    let timeout = if args.first().copied() == Some("fetch")
        || args.first().copied() == Some("push")
        || args.first().copied() == Some("ls-remote")
    {
        Duration::from_secs(30)
    } else {
        Duration::from_secs(60)
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("git {} timed out after {}s", args.join(" "), timeout.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(format!("git wait failed: {e}")),
        }
    }
    child
        .wait_with_output()
        .map_err(|e| format!("git output: {e}"))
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

struct GitSession {
    config: GitConfig,
    root: PathBuf,
    cache_dir: PathBuf,
    repo: PathBuf,
    env: Vec<(String, String)>,
    askpass: Option<PathBuf>,
    last_oids: HashMap<String, String>,
    last_revision: String,
    last_scope: Option<Vec<String>>,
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

    fn fetch_head(&self) -> Result<Option<String>, String> {
        let Some(oid) = self.ls_remote_head()? else {
            return Ok(None);
        };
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
        Ok(Some(oid))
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
        let Some(oid) = self.fetch_head()? else {
            self.last_oids.clear();
            self.last_revision = String::new();
            self.last_scope = Some(Vec::new());
            return Ok(json!({"revision":"", "entries":[], "unreadable":[], "scope": []}));
        };
        let repo = self.repo.to_string_lossy().to_string();
        let tree = run_git_ok(
            &["--git-dir", &repo, "ls-tree", "-r", "-l", "-z", &oid],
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
        let mut entries = Vec::new();
        let mut unreadable = Vec::new();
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
            let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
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
            let bytes = match run_git_ok(
                &["--git-dir", &repo, "cat-file", "blob", blob_oid],
                Some(&self.root),
                None,
                &self.env_refs(),
            ) {
                Ok(b) => b,
                Err(_) => {
                    unreadable.push(rel);
                    continue;
                }
            };
            let hash = fnv_hex(&bytes);
            self.last_oids.insert(rel.clone(), blob_oid.to_string());
            entries.push(json!({
                "path": rel,
                "size": bytes.len() as u64,
                "mtime": commit_ms,
                "hash": hash,
                "_size_flag": size,
            }));
        }
        // Remove helper field and sort.
        for e in &mut entries {
            if let Some(obj) = e.as_object_mut() {
                obj.remove("_size_flag");
            }
        }
        entries.sort_by(|a, b| {
            a.get("path")
                .and_then(|v| v.as_str())
                .cmp(&b.get("path").and_then(|v| v.as_str()))
        });
        self.last_revision = oid.clone();
        self.last_scope = Some(scope_names.clone());
        Ok(json!({
            "revision": oid,
            "entries": entries,
            "unreadable": unreadable,
            "scope": scope_names,
        }))
    }

    fn fetch(&self, paths: Option<&[String]>, revision: &str) -> Result<Value, String> {
        let repo = self.repo.to_string_lossy().to_string();
        let _ = revision;
        let list: Vec<String> = match paths {
            Some(p) => p.to_vec(),
            None => self.last_oids.keys().cloned().collect(),
        };
        let mut out = Vec::new();
        for path in list {
            let Some(oid) = self.last_oids.get(&path) else {
                return Err(format!("remote path `{path}` was not in the listed revision"));
            };
            let bytes = run_git_ok(
                &["--git-dir", &repo, "cat-file", "blob", oid],
                Some(&self.root),
                None,
                &self.env_refs(),
            )?;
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
        let mut envs = self.env_refs();
        envs.push(("GIT_INDEX_FILE", index_str.as_str()));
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
            for (rel, bytes) in puts {
                let sha = run_git_ok(
                    &["--git-dir", &repo, "hash-object", "-w", "--stdin"],
                    Some(&root),
                    Some(bytes),
                    &envs,
                )?;
                let oid = String::from_utf8_lossy(&sha).trim().to_string();
                if oid.is_empty() {
                    return Err("git hash-object returned no id".into());
                }
                let full = full_path(rel);
                let cacheinfo = format!("100644,{oid},{full}");
                run_git_ok(
                    &["--git-dir", &repo, "update-index", "--add", "--cacheinfo", &cacheinfo],
                    Some(&root),
                    None,
                    &envs,
                )?;
            }
            if !deletes.is_empty() {
                let zero = "0".repeat(if expected_revision.len() == 64 { 64 } else { 40 });
                let mut input = String::new();
                for rel in deletes {
                    input.push_str(&format!("0 {zero}\t{}\n", full_path(rel)));
                }
                run_git_ok(
                    &["--git-dir", &repo, "update-index", "--index-info"],
                    Some(&root),
                    Some(input.as_bytes()),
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
                return Ok(json!({"outcome": "committed", "revision": commit}));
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
        if let Ok(v) = &result {
            if v.get("outcome").and_then(|x| x.as_str()) == Some("committed") {
                if let Some(rev) = v.get("revision").and_then(|x| x.as_str()) {
                    self.last_revision = rev.to_string();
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
        let current = self.fetch_head()?.unwrap_or_default();
        if current != expected_revision {
            return Ok(json!({"outcome": "conflict", "revision": current}));
        }
        if puts.is_empty() && deletes.is_empty() {
            return Ok(json!({"outcome": "committed", "revision": current}));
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
                let token = std::env::var(&var).map_err(|_| {
                    format!("sync.git.auth: token environment variable `{var}` is not set")
                })?;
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
    const VERSION: &'static str = "0.1.0";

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
                    "interval_secs": {"type": "integer"}
                }
            }),
        }));
        Ok(())
    }

    fn worker(&mut self, api: &mut Api, op: &str, input: Value) -> PluginResult<Value> {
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
                        askpass,
                        last_oids: HashMap::new(),
                        last_revision: String::new(),
                        last_scope: None,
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
}
