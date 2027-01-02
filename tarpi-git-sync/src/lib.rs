//! Git sync provider plugin. Implements the host sync provider worker ops
//! (`sync.prepare`, `sync.open`, `sync.head`, `sync.fetch`, `sync.commit`,
//! `sync.set_scope`, `sync.status`, `sync.close`) over the Git CLI.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tarpi_plugin::*;

const ITEM_SETTINGS_FILE: &str = ".item-settings";
const DEFAULT_MAX_GIT_HISTORY: u64 = 500;
const TRIM_GC_INTERVAL: u64 = 32;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn unique_suffix() -> String {
    format!(
        "{}-{}",
        std::process::id(),
        TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}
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

#[cfg(unix)]
extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

fn stop_child(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let pid = child.id() as i32;
        unsafe {
            kill(-pid, 15);
            kill(pid, 15);
        }
        let deadline = Instant::now() + Duration::from_millis(300);
        let mut exited = false;
        while Instant::now() < deadline {
            match child.try_wait() {
                Ok(Some(_)) => {
                    exited = true;
                    break;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                Err(_) => break,
            }
        }
        unsafe {
            kill(-pid, 9);
        }
        if !exited {
            let _ = child.kill();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = child.kill();
    }
    let _ = child.wait();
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
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C");
    // Parent Git environment variables (git hooks, IDE terminals, tests)
    // would hijack the private bare cache or its object store.
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_COMMON_DIR",
        "GIT_NAMESPACE",
        "GIT_PREFIX",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
    ] {
        cmd.env_remove(key);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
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
    let mut poll_us = 50u64;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if start.elapsed() > timeout {
                    stop_child(&mut child);
                    // Reader/writer threads own the pipe ends and exit when
                    // the child tree closes them; do not block the caller on
                    // a descendant that might still hold them open.
                    return Err(format!(
                        "git {} timed out after {}s",
                        args.join(" "),
                        timeout.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_micros(poll_us));
                poll_us = (poll_us * 2).min(1_000);
            }
            Err(e) => {
                stop_child(&mut child);
                return Err(format!("git wait failed: {e}"));
            }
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
        || t.contains("stale info")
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
        "system-prompt.jsonl"
        | "vector-memory.yaml"
        | "embeddings.yaml"
        | "summarize-prompt.yaml" => "system",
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
    if let Some(name) = p.strip_prefix("presets/") {
        // Preset files only: `presets/active` is per-machine and never
        // synced, and presets do not nest.
        if name.contains('/') || name == "active" || !name.ends_with(".json") {
            return false;
        }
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

fn quote_fast_import_path(path: &str, out: &mut Vec<u8>) {
    out.push(b'"');
    for &b in path.as_bytes() {
        match b {
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'"' => out.extend_from_slice(b"\\\""),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\t' => out.extend_from_slice(b"\\t"),
            0x00..=0x1f | 0x7f => {
                out.extend_from_slice(format!("\\{b:03o}").as_bytes());
            }
            _ => out.push(b),
        }
    }
    out.push(b'"');
}

fn build_commit_stream(
    expected_revision: &str,
    puts: &[(String, Vec<u8>)],
    deletes: &[String],
    prefix: Option<&str>,
    message: &str,
    now_secs: u64,
) -> (Vec<u8>, Vec<u64>) {
    let mut stream = Vec::with_capacity(256 + puts.iter().map(|(_, b)| b.len() + 64).sum::<usize>());
    let mut blob_marks = Vec::with_capacity(puts.len());
    stream.extend_from_slice(b"reset refs/tarpi/push\n");
    for (i, (_, bytes)) in puts.iter().enumerate() {
        let mark = (i as u64) + 2;
        blob_marks.push(mark);
        stream.extend_from_slice(format!("blob\nmark :{mark}\ndata {}\n", bytes.len()).as_bytes());
        stream.extend_from_slice(bytes);
        stream.push(b'\n');
    }
    stream.extend_from_slice(b"commit refs/tarpi/push\nmark :1\n");
    stream.extend_from_slice(
        format!("author tarpi <tarpi@localhost> {now_secs} +0000\ncommitter tarpi <tarpi@localhost> {now_secs} +0000\n")
            .as_bytes(),
    );
    stream.extend_from_slice(format!("data {}\n", message.len()).as_bytes());
    stream.extend_from_slice(message.as_bytes());
    stream.push(b'\n');
    if !expected_revision.is_empty() {
        stream.extend_from_slice(b"from ");
        stream.extend_from_slice(expected_revision.as_bytes());
        stream.push(b'\n');
    }
    let mut full = String::new();
    for ((rel, _), mark) in puts.iter().zip(&blob_marks) {
        full.clear();
        if let Some(p) = prefix {
            full.push_str(p);
            full.push('/');
        }
        full.push_str(rel);
        stream.extend_from_slice(format!("M 100644 :{mark} ").as_bytes());
        quote_fast_import_path(&full, &mut stream);
        stream.push(b'\n');
    }
    for rel in deletes {
        full.clear();
        if let Some(p) = prefix {
            full.push_str(p);
            full.push('/');
        }
        full.push_str(rel);
        stream.extend_from_slice(b"D ");
        quote_fast_import_path(&full, &mut stream);
        stream.push(b'\n');
    }
    stream.extend_from_slice(b"reset refs/tarpi/push\n");
    (stream, blob_marks)
}

fn write_cache_file(path: &Path, bytes: &[u8]) {
    let tmp = path.with_file_name(format!(
        "{}.tmp-{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("cache"),
        unique_suffix()
    ));
    if std::fs::write(&tmp, bytes).is_err() {
        return;
    }
    #[cfg(windows)]
    {
        let _ = std::fs::remove_file(path);
    }
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

fn build_trim_stream(raws: &[Vec<u8>]) -> Result<(Vec<u8>, Vec<u8>), String> {
    let mut stream = Vec::new();
    stream.extend_from_slice(b"reset refs/tarpi/trim\n");
    let mut newest_tree = Vec::new();
    for (i, raw) in raws.iter().enumerate().rev() {
        let c = parse_rewrite_commit(raw)?;
        if i == 0 {
            newest_tree = c.tree.clone();
        }
        stream.extend_from_slice(b"commit refs/tarpi/trim\n");
        if i == 0 {
            stream.extend_from_slice(b"mark :1\n");
        }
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
    stream.extend_from_slice(b"reset refs/tarpi/trim\n");
    Ok((stream, newest_tree))
}

/// Build a bridge commit object that carries the old tip's whole history and
/// the rewritten chain as parents. Pushing this bridge first lets Git mark
/// every unchanged historical tree/blob as a boundary object; the follow-up
/// forced push then only updates the branch ref.
fn build_bridge_commit(
    tree: &[u8],
    old_commits: &[String],
    new_tip: &str,
    now_secs: u64,
) -> Vec<u8> {
    let mut body = Vec::with_capacity(256 + old_commits.len() * 50);
    body.extend_from_slice(b"tree ");
    body.extend_from_slice(tree);
    body.push(b'\n');
    for oid in old_commits {
        body.extend_from_slice(b"parent ");
        body.extend_from_slice(oid.as_bytes());
        body.push(b'\n');
    }
    body.extend_from_slice(b"parent ");
    body.extend_from_slice(new_tip.as_bytes());
    body.push(b'\n');
    body.extend_from_slice(
        format!(
            "author tarpi <tarpi@localhost> {now_secs} +0000\ncommitter tarpi <tarpi@localhost> {now_secs} +0000\n\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(b"tarpi history trim\n");
    body
}

fn parse_export_marks(bytes: &[u8]) -> HashMap<u64, String> {
    let mut marks = HashMap::new();
    for line in String::from_utf8_lossy(bytes).lines() {
        let mut parts = line.split_whitespace();
        let Some(mark) = parts.next() else { continue };
        let Some(oid) = parts.next() else { continue };
        if let Some(n) = mark.strip_prefix(':').and_then(|s| s.parse::<u64>().ok()) {
            marks.insert(n, oid.to_string());
        }
    }
    marks
}

fn commit_time_ms_from_raw(raw: &[u8]) -> u64 {
    let header_end = raw.windows(2).position(|w| w == b"\n\n").unwrap_or(raw.len());
    let header = &raw[..header_end];
    for line in header.split(|&b| b == b'\n') {
        if let Some(rest) = line.strip_prefix(b"committer ") {
            let mut it = rest.rsplit(|&b| b == b' ');
            let _tz = it.next();
            if let Some(ts) = it.next() {
                if let Ok(text) = std::str::from_utf8(ts) {
                    if let Ok(secs) = text.parse::<u64>() {
                        return secs.saturating_mul(1000);
                    }
                }
            }
        }
    }
    0
}

struct GitSession {
    config: GitConfig,
    root: PathBuf,
    cache_dir: PathBuf,
    repo: PathBuf,
    env: Vec<(String, String)>,
    _askpass: Option<PathBuf>,
    last_oids: HashMap<String, String>,
    last_mtimes: HashMap<String, u64>,
    last_revision: String,
    last_scope: Option<Vec<String>>,
    last_head_json: Option<Value>,
    verified_history: Option<(String, u64)>,
    blob_hashes: HashMap<String, (u64, String)>,
    blob_hashes_loaded: bool,
    cache_existed: bool,
}

impl GitSession {
    fn branch_ref(&self) -> String {
        format!("refs/heads/{}", self.config.branch)
    }

    fn env_refs(&self) -> Vec<(&str, &str)> {
        self.env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
    }

    fn repo_str(&self) -> String {
        self.repo.to_string_lossy().to_string()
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

    fn local_remote_ref(&self) -> Option<String> {
        if let Ok(text) = std::fs::read_to_string(self.repo.join("refs/tarpi/remote")) {
            let oid = text.trim();
            if matches!(oid.len(), 40 | 64) && oid.chars().all(|c| c.is_ascii_hexdigit()) {
                return Some(oid.to_string());
            }
        }
        if let Ok(text) = std::fs::read_to_string(self.repo.join("packed-refs")) {
            for line in text.lines() {
                if line.starts_with('#') || line.starts_with('^') {
                    continue;
                }
                let mut parts = line.split_whitespace();
                let (Some(oid), Some(name)) = (parts.next(), parts.next()) else {
                    continue;
                };
                if name == "refs/tarpi/remote"
                    && matches!(oid.len(), 40 | 64)
                    && oid.chars().all(|c| c.is_ascii_hexdigit())
                {
                    return Some(oid.to_string());
                }
            }
        }
        None
    }

    fn update_remote_ref(&self, oid: &str) -> Result<(), String> {
        let repo = self.repo_str();
        run_git_ok(
            &["--git-dir", &repo, "update-ref", "refs/tarpi/remote", oid],
            Some(&self.root),
            None,
            &self.env_refs(),
        )?;
        Ok(())
    }

    /// Remove leftovers a killed/timed-out git child can leave in the private
    /// bare repo: stale `.lock` files (which otherwise make every later
    /// fetch/ref update fail with "File exists" forever) and temporary pack
    /// files. Called under the host sync round lock.
    fn clean_stale_git_state(&self) {
        fn remove_locks(dir: &Path, depth: usize) {
            if depth > 8 {
                return;
            }
            let Ok(rd) = std::fs::read_dir(dir) else {
                return;
            };
            for e in rd.flatten() {
                let path = e.path();
                let Ok(ft) = e.file_type() else { continue };
                if ft.is_dir() {
                    remove_locks(&path, depth + 1);
                } else if ft.is_file() && e.file_name().to_string_lossy().ends_with(".lock") {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        remove_locks(&self.repo, 0);
        if let Ok(rd) = std::fs::read_dir(self.repo.join("objects").join("pack")) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().starts_with("tmp_") {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }

    fn blob_cache_path(&self) -> PathBuf {
        self.cache_dir.join("blob-hashes")
    }

    fn ensure_blob_hashes(&mut self) {
        if self.blob_hashes_loaded {
            return;
        }
        self.blob_hashes_loaded = true;
        let Ok(text) = std::fs::read_to_string(self.blob_cache_path()) else {
            return;
        };
        for line in text.lines() {
            let mut parts = line.split_whitespace();
            let (Some(oid), Some(size), Some(hash)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            if matches!(oid.len(), 40 | 64)
                && oid.chars().all(|c| c.is_ascii_hexdigit())
                && hash.len() == 16
                && hash.chars().all(|c| c.is_ascii_hexdigit())
            {
                if let Ok(size) = size.parse::<u64>() {
                    self.blob_hashes.insert(oid.to_string(), (size, hash.to_string()));
                }
            }
        }
    }

    fn persist_blob_hashes(&self) {
        let mut keys: Vec<&String> = self.blob_hashes.keys().collect();
        keys.sort();
        let mut text = String::with_capacity(self.blob_hashes.len() * 80);
        for key in keys {
            if let Some((size, hash)) = self.blob_hashes.get(key) {
                text.push_str(key);
                text.push(' ');
                text.push_str(&size.to_string());
                text.push(' ');
                text.push_str(hash);
                text.push('\n');
            }
        }
        write_cache_file(&self.blob_cache_path(), text.as_bytes());
    }

    fn head_cache_path(&self, revision: &str) -> PathBuf {
        let key = format!(
            "v1\n{}\n{}\n{}\n{}",
            self.config.remote,
            self.config.branch,
            self.config.path.as_deref().unwrap_or(""),
            revision
        );
        self.cache_dir.join(format!("head-{}.json", fnv_hex(key.as_bytes())))
    }

    fn load_cached_head(
        &self,
        revision: &str,
    ) -> Option<(Value, Option<u64>, HashMap<String, String>)> {
        let bytes = std::fs::read(self.head_cache_path(revision)).ok()?;
        let env: Value = serde_json::from_slice(&bytes).ok()?;
        if env.get("v").and_then(Value::as_u64) != Some(1) {
            return None;
        }
        if env.get("revision").and_then(Value::as_str) != Some(revision) {
            return None;
        }
        let entries = env.get("entries")?.clone();
        let unreadable = env.get("unreadable")?.clone();
        let scope = env.get("scope")?.clone();
        let history_count = env.get("history_count").and_then(Value::as_u64);
        let mut oids = HashMap::new();
        if let Some(map) = env.get("oids").and_then(Value::as_object) {
            for (k, v) in map {
                if let Some(oid) = v.as_str() {
                    oids.insert(k.clone(), oid.to_string());
                }
            }
        }
        let value = json!({
            "revision": revision,
            "entries": entries,
            "unreadable": unreadable,
            "scope": scope,
        });
        Some((value, history_count, oids))
    }

    fn store_cached_head(&self, revision: &str, value: &Value, history_count: Option<u64>) {
        let Some(entries) = value.get("entries").cloned() else {
            return;
        };
        let unreadable = value
            .get("unreadable")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        let scope = value
            .get("scope")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        let oids: serde_json::Map<String, Value> = self
            .last_oids
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        let env = json!({
            "v": 1,
            "revision": revision,
            "entries": entries,
            "unreadable": unreadable,
            "scope": scope,
            "history_count": history_count,
            "oids": oids,
        });
        if let Ok(bytes) = serde_json::to_vec(&env) {
            write_cache_file(&self.head_cache_path(revision), &bytes);
        }
    }

    fn fetch_tip(&mut self, known_oid: &str) -> Result<Option<String>, String> {
        let repo = self.repo_str();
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
        let fetched = self.local_remote_ref().unwrap_or_else(|| known_oid.to_string());
        if fetched.is_empty() {
            return Err("fetched Git commit object is missing".into());
        }
        let trimmed = self.trim_history(&fetched)?;
        Ok(Some(trimmed.unwrap_or(fetched)))
    }

    fn fetch_head(&mut self) -> Result<Option<String>, String> {
        let Some(oid) = self.ls_remote_head()? else {
            return Ok(None);
        };
        self.fetch_tip(&oid)
    }

    fn has_local_commit(&self, oid: &str) -> bool {
        let repo = self.repo_str();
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
        let repo = self.repo_str();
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
        let repo = self.repo_str();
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

    fn maybe_trim_gc(&self) {
        let counter_path = self.cache_dir.join("trim-ops");
        let count = std::fs::read_to_string(&counter_path)
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0)
            + 1;
        let _ = std::fs::write(&counter_path, format!("{count}\n"));
        if count % TRIM_GC_INTERVAL == 0 {
            let repo = self.repo_str();
            let _ = run_git(
                &["--git-dir", &repo, "gc", "--prune=now", "--quiet"],
                Some(&self.root),
                None,
                &self.env_refs(),
            );
        }
    }

    /// Cap the remote branch at `max_git_history` commits. Rewrites the kept
    /// chain in one fast-import batch, publishes it in two lease-protected
    /// pushes (a bridge commit lets Git exclude unchanged trees/blobs), and
    /// only occasionally prunes the local cache.
    fn trim_history(&mut self, tip: &str) -> Result<Option<String>, String> {
        let limit = self.config.max_git_history;
        if limit == 0 {
            return Ok(None);
        }
        if let Some((known_tip, count)) = &self.verified_history {
            if known_tip == tip && *count <= limit {
                return Ok(None);
            }
        }
        let probe = limit.saturating_add(1);
        let commits = self.rev_list(tip, probe)?;
        if (commits.len() as u64) <= limit {
            self.verified_history = Some((tip.to_string(), commits.len() as u64));
            return Ok(None);
        }
        let keep = limit.min(usize::MAX as u64) as usize;
        let kept: Vec<String> = commits[..keep].to_vec();
        let repo = self.repo_str();
        let mut batch_in = String::with_capacity(kept.iter().map(|o| o.len() + 1).sum());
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
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let (stream, newest_tree) = build_trim_stream(&raws)?;
        let marks_path = self
            .cache_dir
            .join(format!("trim-marks-{}", unique_suffix()));
        let _ = std::fs::remove_file(&marks_path);
        let marks_arg = format!("--export-marks={}", marks_path.to_string_lossy());
        run_git_ok(
            &["--git-dir", &repo, "fast-import", "--quiet", "--force", &marks_arg],
            Some(&self.root),
            Some(&stream),
            &self.env_refs(),
        )?;
        let marks_bytes = std::fs::read(&marks_path)
            .map_err(|e| format!("read git fast-import marks: {e}"))?;
        let _ = std::fs::remove_file(&marks_path);
        let marks = parse_export_marks(&marks_bytes);
        let new_tip = marks
            .get(&1)
            .cloned()
            .ok_or_else(|| "fast-import returned no trimmed commit".to_string())?;
        if new_tip.is_empty() {
            return Err("fast-import returned an empty trim commit".into());
        }
        let bridge_body = build_bridge_commit(&newest_tree, &kept, &new_tip, now_secs);
        let bridge = String::from_utf8_lossy(&run_git_ok(
            &["--git-dir", &repo, "hash-object", "-t", "commit", "-w", "--stdin"],
            Some(&self.root),
            Some(&bridge_body),
            &self.env_refs(),
        )?)
        .trim()
        .to_string();
        if bridge.is_empty() {
            return Err("failed to write trim bridge commit".into());
        }
        // Push the bridge commit (fast-forward from the old tip). Because the
        // old tip is its first parent, Git excludes every unchanged tree/blob.
        let lease_bridge = format!(
            "--force-with-lease=refs/heads/{}:{}",
            self.config.branch, tip
        );
        let refspec_bridge = format!("{bridge}:refs/heads/{}", self.config.branch);
        let out = run_git(
            &[
                "--git-dir",
                &repo,
                "push",
                "--quiet",
                "--no-verify",
                &lease_bridge,
                &self.config.remote,
                &refspec_bridge,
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
                "git history trim bridge push to {} failed: {}",
                redact_remote(&self.config.remote),
                redact_remote(text.trim())
            ));
        }
        // Force the branch to the rewritten chain. The bridge ref advertises
        // the rewritten commits, so this push transfers only the ref update.
        let lease_new = format!(
            "--force-with-lease=refs/heads/{}:{}",
            self.config.branch, bridge
        );
        let refspec_new = format!("{new_tip}:refs/heads/{}", self.config.branch);
        let out = run_git(
            &[
                "--git-dir",
                &repo,
                "push",
                "--quiet",
                "--no-verify",
                &lease_new,
                &self.config.remote,
                &refspec_new,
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
        self.update_remote_ref(&new_tip)?;
        self.maybe_trim_gc();
        self.verified_history = Some((new_tip.clone(), limit));
        Ok(Some(new_tip))
    }

    /// Last commit time (ms) touching each of `paths` at `oid`. Git stores
    /// no per-file mtime, so conflict resolution uses the timestamp of the
    /// latest commit that changed each path instead of the branch tip time.
    fn log_path_mtimes(&self, oid: &str, paths: &[String]) -> HashMap<String, u64> {
        let repo = self.repo_str();
        let prefix = self.config.path.as_ref().map(|p| format!("{p}/"));
        let mut args: Vec<String> = vec![
            "--git-dir".into(),
            repo.clone(),
            "-c".into(),
            "core.quotePath=false".into(),
            "log".into(),
            "--format=@%ct".into(),
            "--name-only".into(),
            oid.to_string(),
        ];
        if !paths.is_empty() && paths.len() <= 64 {
            args.push("--".into());
            for p in paths {
                let full = match &self.config.path {
                    Some(prefix) => format!("{prefix}/{p}"),
                    None => p.clone(),
                };
                args.push(full);
            }
        }
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let Ok(out) = run_git_ok(&arg_refs, Some(&self.root), None, &self.env_refs()) else {
            return HashMap::new();
        };
        let wanted: HashSet<&str> = if paths.len() <= 64 {
            paths.iter().map(String::as_str).collect()
        } else {
            HashSet::new()
        };
        let mut mtimes: HashMap<String, u64> = HashMap::new();
        let mut current_ms = 0u64;
        for line in String::from_utf8_lossy(&out).lines() {
            let line = line.trim_end_matches('\r');
            if let Some(ts) = line.strip_prefix('@') {
                current_ms = ts
                    .parse::<u64>()
                    .ok()
                    .map(|s| s.saturating_mul(1000))
                    .unwrap_or(0);
                continue;
            }
            if line.is_empty() {
                continue;
            }
            let rel = match &prefix {
                Some(prefix) => match line.strip_prefix(prefix.as_str()) {
                    Some(rest) => rest,
                    None => continue,
                },
                None => line,
            };
            if !wanted.is_empty() && !wanted.contains(rel) {
                continue;
            }
            if !mtimes.contains_key(rel) {
                mtimes.insert(rel.to_string(), current_ms);
            }
        }
        mtimes
    }

    fn head(&mut self) -> Result<Value, String> {
        self.clean_stale_git_state();
        let Some(remote_oid) = self.ls_remote_head()? else {
            self.last_oids.clear();
            self.last_mtimes.clear();
            self.last_revision.clear();
            self.last_scope = Some(Vec::new());
            self.last_head_json = None;
            return Ok(json!({"revision":"", "entries":[], "unreadable":[], "scope": []}));
        };
        if remote_oid == self.last_revision {
            if let Some(cached) = &self.last_head_json {
                return Ok(cached.clone());
            }
        }
        if self.cache_existed && self.local_remote_ref().as_deref() == Some(remote_oid.as_str()) {
            if let Some((cached, history_count, oids)) = self.load_cached_head(&remote_oid) {
                let limit = self.config.max_git_history;
                let history_ok = if limit == 0 {
                    true
                } else {
                    history_count.is_some_and(|count| count <= limit)
                };
                if history_ok {
                    self.last_oids = oids;
                    self.last_scope = cached
                        .get("scope")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|x| x.as_str().map(str::to_string))
                                .collect()
                        });
                    self.last_revision = remote_oid;
                    self.last_mtimes = cached
                        .get("entries")
                        .and_then(Value::as_array)
                        .map(|entries| {
                            entries
                                .iter()
                                .filter_map(|e| {
                                    Some((
                                        e.get("path")?.as_str()?.to_string(),
                                        e.get("mtime")?.as_u64()?,
                                    ))
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    self.last_head_json = Some(cached.clone());
                    if let Some(count) = history_count {
                        self.verified_history = Some((self.last_revision.clone(), count));
                    }
                    return Ok(cached);
                }
            }
        }
        let repo = self.repo_str();
        let tree_res = if self.cache_existed {
            run_git_ok(
                &["--git-dir", &repo, "ls-tree", "-r", "-z", &remote_oid],
                Some(&self.root),
                None,
                &self.env_refs(),
            )
        } else {
            Err(String::new())
        };
        let (oid, tree) = match tree_res {
            Ok(tree) => {
                let trimmed = self.trim_history(&remote_oid)?;
                (trimmed.unwrap_or_else(|| remote_oid.clone()), tree)
            }
            Err(_) => {
                let Some(oid) = self.fetch_tip(&remote_oid)? else {
                    return Ok(json!({"revision":"", "entries":[], "unreadable":[], "scope": []}));
                };
                let tree = run_git_ok(
                    &["--git-dir", &repo, "ls-tree", "-r", "-z", &oid],
                    Some(&self.root),
                    None,
                    &self.env_refs(),
                )?;
                (oid, tree)
            }
        };
        let prefix_slash = self.config.path.as_ref().map(|p| format!("{p}/"));
        let items_blob_oid = {
            let mut found = None;
            for chunk in tree.split(|b| *b == 0) {
                if chunk.is_empty() {
                    continue;
                }
                let Some(tab) = chunk.iter().position(|b| *b == b'\t') else {
                    continue;
                };
                let Ok(raw_path) = std::str::from_utf8(&chunk[tab + 1..]) else {
                    continue;
                };
                let rel = match &prefix_slash {
                    Some(prefix) => match raw_path.strip_prefix(prefix.as_str()) {
                        Some(rest) => rest,
                        None => continue,
                    },
                    None => raw_path,
                };
                if rel == ITEM_SETTINGS_FILE {
                    if let Ok(meta) = std::str::from_utf8(&chunk[..tab]) {
                        found = meta.split_whitespace().nth(2).map(str::to_string);
                    }
                    break;
                }
            }
            found
        };
        let mut batch_input = format!("{oid}\n");
        if let Some(blob_oid) = &items_blob_oid {
            batch_input.push_str(blob_oid);
            batch_input.push('\n');
        }
        let batch_out = run_git_ok(
            &["--git-dir", &repo, "cat-file", "--batch"],
            Some(&self.root),
            Some(batch_input.as_bytes()),
            &self.env_refs(),
        )?;
        let query_count = if items_blob_oid.is_some() { 2 } else { 1 };
        let raws = parse_cat_file_batch(&batch_out, query_count, None)?;
        let commit_raw = raws
            .first()
            .and_then(|v| v.as_deref())
            .ok_or_else(|| "Git commit object is missing".to_string())?;
        let commit_ms = commit_time_ms_from_raw(commit_raw);
        let items: Option<Vec<String>> = match raws.get(1).and_then(|v| v.as_ref()) {
            Some(bytes) => Some(parse_item_settings(bytes)?),
            None => None,
        };
        let scope_names = items.unwrap_or_default();
        let scope_set: HashSet<String> = scope_names.iter().cloned().collect();
        let mut unreadable = Vec::new();
        let mut pending: Vec<(String, String)> = Vec::new();
        for chunk in tree.split(|b| *b == 0) {
            if chunk.is_empty() {
                continue;
            }
            let Some(tab) = chunk.iter().position(|b| *b == b'\t') else {
                continue;
            };
            let Ok(meta) = std::str::from_utf8(&chunk[..tab]) else {
                continue;
            };
            let raw_path_bytes = &chunk[tab + 1..];
            let raw_path: std::borrow::Cow<str> = match std::str::from_utf8(raw_path_bytes) {
                Ok(s) => std::borrow::Cow::Borrowed(s),
                Err(_) => std::borrow::Cow::Owned(String::from_utf8_lossy(raw_path_bytes).into_owned()),
            };
            let rel: std::borrow::Cow<str> = match &prefix_slash {
                Some(prefix) => match raw_path.strip_prefix(prefix.as_str()) {
                    Some(rest) => std::borrow::Cow::Borrowed(rest),
                    None => continue,
                },
                None => raw_path,
            };
            if rel == ITEM_SETTINGS_FILE {
                continue;
            }
            let mut parts = meta.split_whitespace();
            let mode = parts.next().unwrap_or("");
            let kind = parts.next().unwrap_or("");
            let blob_oid = parts.next().unwrap_or("");
            let rel_s = rel.as_ref();
            if !valid_path(rel_s) {
                if item_of_path(rel_s).is_some() {
                    unreadable.push(rel_s.to_string());
                }
                continue;
            }
            let item = item_of_path(rel_s).unwrap_or_default();
            if !scope_set.contains(&item) {
                continue;
            }
            if kind != "blob" || !matches!(mode, "100644" | "100755") {
                unreadable.push(rel_s.to_string());
                continue;
            }
            pending.push((rel.into_owned(), blob_oid.to_string()));
        }
        self.ensure_blob_hashes();
        let mut missing: Vec<String> = Vec::new();
        let mut missing_set: HashSet<String> = HashSet::new();
        for (_, oid) in &pending {
            if !self.blob_hashes.contains_key(oid) && missing_set.insert(oid.clone()) {
                missing.push(oid.clone());
            }
        }
        let mut dirty = false;
        if !missing.is_empty() {
            let blobs = self.cat_file_blobs(&missing)?;
            for (oid, bytes) in missing.into_iter().zip(blobs) {
                if let Some(bytes) = bytes {
                    let hash = fnv_hex(&bytes);
                    self.blob_hashes.insert(oid, (bytes.len() as u64, hash));
                    dirty = true;
                }
            }
        }
        if dirty {
            self.persist_blob_hashes();
        }
        let prev_oids = self.last_oids.clone();
        let prev_mtimes = std::mem::take(&mut self.last_mtimes);
        let mut mtimes: HashMap<String, u64> = HashMap::new();
        let mut need_times: Vec<String> = Vec::new();
        for (rel, blob_oid) in &pending {
            if prev_oids.get(rel) == Some(blob_oid) {
                if let Some(t) = prev_mtimes.get(rel) {
                    mtimes.insert(rel.clone(), *t);
                    continue;
                }
            }
            need_times.push(rel.clone());
        }
        if !need_times.is_empty() {
            let found = self.log_path_mtimes(&oid, &need_times);
            for rel in need_times {
                let t = found.get(&rel).copied().unwrap_or(commit_ms);
                mtimes.insert(rel, t);
            }
        }
        let mut entries = Vec::with_capacity(pending.len());
        self.last_oids.clear();
        for (rel, blob_oid) in pending {
            let Some((size, hash)) = self.blob_hashes.get(&blob_oid).cloned() else {
                unreadable.push(rel);
                continue;
            };
            let mtime = mtimes.get(&rel).copied().unwrap_or(commit_ms);
            self.last_oids.insert(rel.clone(), blob_oid);
            entries.push(json!({
                "path": rel,
                "size": size,
                "mtime": mtime,
                "hash": hash,
            }));
        }
        self.last_mtimes = mtimes;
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
        self.last_revision = oid.clone();
        self.last_scope = Some(scope_names);
        self.last_head_json = Some(value.clone());
        let history_count = if self.config.max_git_history == 0 {
            None
        } else {
            self.verified_history
                .as_ref()
                .filter(|(tip, _)| tip == &oid)
                .map(|(_, count)| *count)
        };
        self.store_cached_head(&oid, &value, history_count);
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
        let repo = self.repo_str();
        let root = self.root.clone();
        let prefix = self.config.path.clone();
        let remote = self.config.remote.clone();
        let branch = self.config.branch.clone();
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let message = format!("tarpi sync: {} file(s)", puts.len() + deletes.len());
        let (stream, blob_marks) =
            build_commit_stream(expected_revision, puts, deletes, prefix.as_deref(), &message, now_secs);
        let marks_path = self
            .cache_dir
            .join(format!("import-marks-{}", unique_suffix()));
        let _ = std::fs::remove_file(&marks_path);
        let marks_arg = format!("--export-marks={}", marks_path.to_string_lossy());
        let result = (|| -> Result<(Value, Vec<(String, String)>), String> {
            run_git_ok(
                &["--git-dir", &repo, "fast-import", "--quiet", "--force", &marks_arg],
                Some(&root),
                Some(&stream),
                &self.env_refs(),
            )?;
            let marks_bytes = std::fs::read(&marks_path)
                .map_err(|e| format!("read git fast-import marks: {e}"))?;
            let marks = parse_export_marks(&marks_bytes);
            let commit = marks
                .get(&1)
                .cloned()
                .ok_or_else(|| "git fast-import returned no commit".to_string())?;
            if commit.is_empty() {
                return Err("git fast-import returned no commit".into());
            }
            let mut pushed_oids = Vec::with_capacity(puts.len());
            for (i, mark) in blob_marks.iter().enumerate() {
                if let Some(oid) = marks.get(mark) {
                    pushed_oids.push((puts[i].0.clone(), oid.clone()));
                }
            }
            let lease = format!(
                "--force-with-lease=refs/heads/{}:{}",
                branch, expected_revision
            );
            let refspec = format!("{commit}:refs/heads/{branch}");
            let out = run_git(
                &[
                    "--git-dir",
                    &repo,
                    "push",
                    "--quiet",
                    "--no-verify",
                    &lease,
                    &remote,
                    &refspec,
                ],
                Some(&root),
                None,
                &self.env_refs(),
            )?;
            if !out.status.success() {
                let text = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                );
                if is_non_fast_forward(&text) {
                    let current = ls_remote_head_raw(&remote, &branch, &root, &self.env_refs())
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    return Ok((json!({"outcome": "conflict", "revision": current}), Vec::new()));
                }
                return Ok((
                    json!({
                        "outcome": "failed",
                        "retryable": false,
                        "message": format!("git push to {} failed: {}", redact_remote(&remote), redact_remote(text.trim()))
                    }),
                    Vec::new(),
                ));
            }
            self.update_remote_ref(&commit)?;
            let revision = match self.config.max_git_history {
                0 => {
                    self.verified_history = None;
                    commit.clone()
                }
                limit => match &self.verified_history {
                    Some((known_tip, count))
                        if known_tip == expected_revision && *count < limit =>
                    {
                        self.verified_history = Some((commit.clone(), count + 1));
                        commit.clone()
                    }
                    _ => self.trim_history(&commit)?.unwrap_or_else(|| commit.clone()),
                },
            };
            Ok((json!({"outcome": "committed", "revision": revision}), pushed_oids))
        })();
        let _ = std::fs::remove_file(&marks_path);
        if let Ok((value, pushed_oids)) = &result {
            if value.get("outcome").and_then(|x| x.as_str()) == Some("committed") {
                if let Some(rev) = value.get("revision").and_then(|x| x.as_str()) {
                    self.last_revision = rev.to_string();
                    for (path, oid) in pushed_oids {
                        self.last_oids.insert(path.clone(), oid.clone());
                    }
                    for path in deletes {
                        self.last_oids.remove(path);
                        self.last_mtimes.remove(path);
                    }
                    let touches_settings = puts.iter().any(|(p, _)| p == ITEM_SETTINGS_FILE)
                        || deletes.iter().any(|p| p == ITEM_SETTINGS_FILE);
                    if touches_settings {
                        self.last_head_json = None;
                        self.last_mtimes.clear();
                    } else if let Some(cached) = self.last_head_json.clone() {
                        if cached.get("revision").and_then(|x| x.as_str()) == Some(expected_revision) {
                            let now_ms = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_millis() as u64)
                                .unwrap_or(0);
                            let deleted: HashSet<&str> = deletes.iter().map(String::as_str).collect();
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
                                self.last_mtimes.insert(path.clone(), now_ms);
                            }
                            entries.sort_by(|a, b| {
                                a.get("path")
                                    .and_then(|v| v.as_str())
                                    .cmp(&b.get("path").and_then(|v| v.as_str()))
                            });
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
                            self.last_head_json = Some(updated.clone());
                            let history_count = if self.config.max_git_history == 0 {
                                None
                            } else {
                                self.verified_history
                                    .as_ref()
                                    .filter(|(tip, _)| tip == rev)
                                    .map(|(_, count)| *count)
                            };
                            self.store_cached_head(rev, &updated, history_count);
                        } else {
                            self.last_head_json = None;
                            self.last_mtimes.clear();
                        }
                    }
                }
            }
        }
        result.map(|(value, _)| value)
    }

    fn commit(
        &mut self,
        expected_revision: &str,
        puts: &[(String, Vec<u8>)],
        deletes: &[String],
    ) -> Result<Value, String> {
        self.clean_stale_git_state();
        if puts.is_empty() && deletes.is_empty() {
            let current = self.ls_remote_head()?.unwrap_or_default();
            if current != expected_revision {
                return Ok(json!({"outcome": "conflict", "revision": current}));
            }
            return Ok(json!({"outcome": "committed", "revision": current}));
        }
        if !expected_revision.is_empty()
            && expected_revision != self.last_revision
            && !self.has_local_commit(expected_revision)
        {
            let _ = self.fetch_tip(expected_revision)?;
        }
        self.build_and_push(expected_revision, puts, deletes)
    }

    fn set_scope(&mut self, scope: &[String]) -> Result<Value, String> {
        self.clean_stale_git_state();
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
        let mut env: Vec<(String, String)> = vec![("GIT_TERMINAL_PROMPT".into(), "0".into())];
        let mut askpass = None;
        match cfg.auth.as_str() {
            "ssh" => {
                if std::env::var_os("GIT_SSH_COMMAND").is_none() {
                    env.push(("GIT_SSH_COMMAND".into(), "ssh -o BatchMode=yes".into()));
                }
            }
            "token" => {
                let var = cfg.token_env.clone().unwrap_or_else(|| "TARPI_GIT_TOKEN".into());
                match std::env::var(&var) {
                    Ok(v) if !v.is_empty() => {}
                    _ => {
                        return Err(format!(
                            "sync.git.auth: token environment variable `{var}` is not set"
                        ))
                    }
                }
                std::fs::create_dir_all(cache_dir).ok();
                let script = cache_dir.join("askpass.sh");
                let body = format!(
                    "#!/bin/sh\ncase \"$1\" in\n  *sername*|*SSH*) printf '%s\\n' \"${{TARPI_GIT_USERNAME:-x-access-token}}\" ;;\n  *) printf '%s\\n' \"${{{var}}}\" ;;\nesac\n"
                );
                if std::fs::read_to_string(&script).ok().as_deref() != Some(body.as_str()) {
                    std::fs::write(&script, &body)
                        .map_err(|e| format!("writing git askpass helper: {e}"))?;
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700));
                }
                let script_str = if cfg!(windows) {
                    script.to_string_lossy().replace('\\', "/")
                } else {
                    script.to_string_lossy().to_string()
                };
                env.push(("GIT_ASKPASS".into(), script_str));
                env.push(("GIT_ASKPASS_REQUIRE".into(), "force".into()));
                env.push(("GIT_TERMINAL_PROMPT".into(), "0".into()));
                askpass = Some(script);
            }
            "helper" | "auto" => {}
            _ => {}
        }
        // Use environment-provided config so every git invocation disables
        // repository hooks and (for token auth) resets ambient credential
        // helpers that could override the askpass token.
        let no_hooks = cache_dir.join("hooks-disabled");
        let mut pairs: Vec<(&str, String)> = Vec::new();
        if cfg.auth == "token" {
            pairs.push(("credential.helper", String::new()));
        }
        pairs.push(("core.hooksPath", no_hooks.to_string_lossy().to_string()));
        env.push(("GIT_CONFIG_COUNT".into(), pairs.len().to_string()));
        for (i, (k, v)) in pairs.iter().enumerate() {
            env.push((format!("GIT_CONFIG_KEY_{i}"), (*k).to_string()));
            env.push((format!("GIT_CONFIG_VALUE_{i}"), v.clone()));
        }
        Ok((env, askpass))
    }
}

impl Plugin for GitPlugin {
    const ID: &'static str = "dev.qxb3.tarpi-git-sync";
    const VERSION: &'static str = "0.4.1";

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
            cli_aliases: vec!["git-sync".into()],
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
                let identity = format!(
                    "git-{}",
                    fnv_hex(
                        format!(
                            "{}\n{}\n{}",
                            cfg.remote.trim(),
                            cfg.branch,
                            cfg.path.as_deref().unwrap_or("")
                        )
                        .as_bytes()
                    )
                );
                let workspace_key = if purpose == "connect" {
                    identity.clone()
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
                    "identity": identity,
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
                let cache_existed = repo.exists();
                if !cache_existed {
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
                        last_mtimes: HashMap::new(),
                        last_revision: String::new(),
                        last_scope: None,
                        last_head_json: None,
                        verified_history: None,
                        blob_hashes: HashMap::new(),
                        blob_hashes_loaded: false,
                        cache_existed,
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
                lines.push(format!("clean_api_keys: {}", session.config.clean_api_keys));
                lines.push(format!("interval_secs: {}", session.config.interval_secs));
                lines.push(format!("max_git_history: {}", session.config.max_git_history));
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
        unsafe { Api::from_host(std::ptr::null(), "dev.qxb3.tarpi-git-sync", true) }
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
        let cfg = json!({"remote": remote_s, "branch": "data", "path": "/my prefix", "auth": "auto"});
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
        assert!(tree.contains("my prefix/api.yaml"), "{tree}");
        // set_scope writes .item-settings and read-head hides it.
        p.worker(&mut a, "sync.set_scope", json!({"session_token": token, "scope": ["chat", "config"]})).unwrap();
        let head2 = p.worker(&mut a, "sync.head", json!({"session_token": token})).unwrap();
        assert_eq!(head2["scope"], json!(["chat", "config"]));
        assert!(!head2["entries"].as_array().unwrap().iter().any(|e| e["path"] == ".item-settings"));
        let status = p.worker(&mut a, "sync.status", json!({"session_token": token})).unwrap();
        let status_lines: Vec<&str> = status["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l.as_str().unwrap())
            .collect();
        assert!(status_lines.iter().any(|l| l.contains("branch data")), "{status_lines:?}");
        assert!(status_lines.iter().any(|l| *l == "clean_api_keys: true"), "{status_lines:?}");
        assert!(status_lines.iter().any(|l| *l == "interval_secs: 60"), "{status_lines:?}");
        assert!(status_lines.iter().any(|l| *l == "max_git_history: 500"), "{status_lines:?}");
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
        // Provider identity changes with remote, branch or path so the host
        // can discard a base that belongs to a different repository.
        let prep_a = p
            .worker(
                &mut a,
                "sync.prepare",
                json!({"config": {"remote": "file:///a.git", "branch": "main", "path": "one"},
                       "paths": {"local": local, "data_root": local}, "purpose": "sync"}),
            )
            .unwrap();
        let prep_b = p
            .worker(
                &mut a,
                "sync.prepare",
                json!({"config": {"remote": "file:///a.git", "branch": "dev", "path": "one"},
                       "paths": {"local": local, "data_root": local}, "purpose": "sync"}),
            )
            .unwrap();
        assert!(prep_a["identity"].as_str().unwrap().starts_with("git-"));
        assert_ne!(prep_a["identity"], prep_b["identity"]);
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
        assert_eq!(item_of_path("summarize-prompt.yaml").as_deref(), Some("system"));
        assert!(valid_path("api.yaml"));
        assert!(valid_path("summarize-prompt.yaml"));
        assert!(valid_path("presets/voyage.json"));
        assert!(!valid_path("presets/active"));
        assert!(!valid_path("presets/sub/voyage.json"));
        assert!(!valid_path("presets/notes.txt"));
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

    fn median_ms(mut samples: Vec<f64>) -> f64 {
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let n = samples.len();
        if n % 2 == 1 {
            samples[n / 2]
        } else {
            (samples[n / 2 - 1] + samples[n / 2]) / 2.0
        }
    }

    fn ms(started: Instant) -> f64 {
        started.elapsed().as_secs_f64() * 1000.0
    }

    /// Real-world benchmark driven by a local clone of
    /// https://github.com/qxb3/tarpi-cxw32 (`TARPI_CXW32_REPO`).
    /// Run with:
    /// `TARPI_CXW32_REPO=/path/to/tarpi-cxw32 cargo test --release cxw32_benchmark -- --ignored --nocapture`
    #[test]
    #[ignore = "performance benchmark"]
    fn cxw32_benchmark() {
        let Ok(src) = std::env::var("TARPI_CXW32_REPO") else {
            eprintln!("TARPI_CXW32_REPO is not set; skipping cxw32 benchmark");
            return;
        };
        let base = unique_base("cxw32");
        std::fs::create_dir_all(&base).unwrap();
        let remote = base.join("remote.git");
        git(&["clone", "--bare", "--quiet", &src, remote.to_str().unwrap()], &base);
        let cfg = json!({
            "remote": format!("file://{}", remote.display()),
            "branch": "main",
            "auth": "auto"
        });
        let mut p = GitPlugin::new();
        let mut a = api();

        // Cold initial pull into an empty cache.
        let local = base.join("local1");
        let data = base.join("data1");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        let paths = json!({"local": local, "data_root": data, "workspace": base.join("ws1")});
        let prep = p
            .worker(&mut a, "sync.prepare", json!({"config": cfg, "paths": paths, "purpose": "sync"}))
            .unwrap();
        let started = Instant::now();
        let open = p
            .worker(&mut a, "sync.open", json!({"config": cfg, "paths": paths, "workspace_key": prep["workspace_key"]}))
            .unwrap();
        let open_ms = ms(started);
        let token = open["session_token"].as_str().unwrap().to_string();
        let started = Instant::now();
        let head = p.worker(&mut a, "sync.head", json!({"session_token": token})).unwrap();
        let cold_head_ms = ms(started);
        let all_paths: Vec<String> = head["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["path"].as_str().unwrap().to_string())
            .collect();
        let started = Instant::now();
        let fetched = p
            .worker(&mut a, "sync.fetch", json!({"session_token": token, "revision": head["revision"], "paths": all_paths}))
            .unwrap();
        let initial_fetch_ms = ms(started);
        assert_eq!(fetched.as_array().unwrap().len(), all_paths.len());

        // Warm unchanged heads.
        let mut samples = Vec::new();
        for _ in 0..10 {
            let started = Instant::now();
            let h = p.worker(&mut a, "sync.head", json!({"session_token": token})).unwrap();
            samples.push(ms(started));
            assert_eq!(h["revision"], head["revision"]);
        }
        let warm_head_ms = median_ms(samples);

        // Small single-file commit + push.
        let mut rev = head["revision"].as_str().unwrap().to_string();
        let mut commit_samples = Vec::new();
        for i in 0..5 {
            let started = Instant::now();
            let c = p
                .worker(
                    &mut a,
                    "sync.commit",
                    json!({
                        "session_token": token,
                        "expected_revision": rev,
                        "puts": [{"path": "api.yaml", "bytes": format!("version: {i}\n").into_bytes(), "mtime": 0}],
                        "deletes": []
                    }),
                )
                .unwrap();
            commit_samples.push(ms(started));
            assert_eq!(c["outcome"], "committed", "{c}");
            rev = c["revision"].as_str().unwrap().to_string();
        }
        let commit_ms = median_ms(commit_samples);

        // Multi-file commit (10 small files from the repository).
        let puts: Vec<Value> = [
            "api.yaml",
            "formatting.yaml",
            "config.yaml",
            "embeddings.yaml",
            "vector-memory.yaml",
            "persona/active",
            "persona/boo.yaml",
            "persona/boo-2.yaml",
            "lorebooks/test.json",
            "chats/Mirei/Mirei01.jsonl",
        ]
        .iter()
        .enumerate()
        .map(|(i, p)| json!({"path": p, "bytes": format!("bench: {i}\n").into_bytes(), "mtime": 0}))
        .collect();
        let started = Instant::now();
        let multi = p
            .worker(
                &mut a,
                "sync.commit",
                json!({"session_token": token, "expected_revision": rev, "puts": puts, "deletes": []}),
            )
            .unwrap();
        let multi_commit_ms = ms(started);
        assert_eq!(multi["outcome"], "committed", "{multi}");
        rev = multi["revision"].as_str().unwrap().to_string();

        // Warm head after commit.
        let started = Instant::now();
        let h2 = p.worker(&mut a, "sync.head", json!({"session_token": token})).unwrap();
        let head_after_commit_ms = ms(started);
        assert_eq!(h2["revision"], rev);

        // New session on the same cache (process restart): re-list existing revision.
        let mut cold_head_samples = Vec::new();
        let mut cold_fetch_samples = Vec::new();
        for _ in 0..5 {
            let mut p2 = GitPlugin::new();
            let mut a2 = api();
            let open2 = p2
                .worker(&mut a2, "sync.open", json!({"config": cfg, "paths": paths, "workspace_key": prep["workspace_key"]}))
                .unwrap();
            let token2 = open2["session_token"].as_str().unwrap().to_string();
            let started = Instant::now();
            let h = p2.worker(&mut a2, "sync.head", json!({"session_token": token2})).unwrap();
            cold_head_samples.push(ms(started));
            let crawl_paths: Vec<String> = h["entries"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["path"].as_str().unwrap().to_string())
                .collect();
            let started = Instant::now();
            let f = p2
                .worker(&mut a2, "sync.fetch", json!({"session_token": token2, "revision": h["revision"], "paths": crawl_paths}))
                .unwrap();
            cold_fetch_samples.push(ms(started));
            assert_eq!(f.as_array().unwrap().len(), crawl_paths.len());
        }
        let cold_session_head_ms = median_ms(cold_head_samples);
        let cold_session_fetch_ms = median_ms(cold_fetch_samples);

        eprintln!(
            "BENCH cxw32 files={} entries={}: open={:.2}ms initial_head={:.2}ms initial_fetch={:.2}ms warm_head={:.2}ms commit1={:.2}ms commit10={:.2}ms head_after_commit={:.2}ms cold_session_head={:.2}ms cold_session_fetch={:.2}ms",
            all_paths.len(),
            head["entries"].as_array().unwrap().len(),
            open_ms,
            cold_head_ms,
            initial_fetch_ms,
            warm_head_ms,
            commit_ms,
            multi_commit_ms,
            head_after_commit_ms,
            cold_session_head_ms,
            cold_session_fetch_ms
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
        // Trimming keeps the newest `max_git_history` commits in order.
        assert_eq!(git_stdout(&remote, &["show", "refs/heads/main~2:api.yaml"]), "version: 2");
        assert_eq!(git_stdout(&remote, &["show", "refs/heads/main~1:api.yaml"]), "version: 3");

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
    #[test]
    fn head_mtime_is_the_last_commit_touching_each_path() {
        let base = unique_base("mtime");
        let remote = base.join("remote.git");
        std::fs::create_dir_all(&remote).unwrap();
        git(&["init", "--bare", "-q"], &remote);
        let mut p = GitPlugin::new();
        let mut a = api();
        let (token, _local, _data) = open_git_session(&mut p, &mut a, &base, &remote, 0);
        let rev0 = p
            .worker(&mut a, "sync.set_scope", json!({"session_token": token, "scope": ["api", "formatting", "preset"]}))
            .unwrap();
        assert!(rev0["ok"].as_bool().unwrap_or(false), "{rev0}");
        let head = p.worker(&mut a, "sync.head", json!({"session_token": token})).unwrap();
        let rev = head["revision"].as_str().unwrap().to_string();
        let rev = commit_file(&mut p, &mut a, &token, &rev, "api.yaml", b"active: one\n".to_vec());
        let first = p.worker(&mut a, "sync.head", json!({"session_token": token})).unwrap();
        let first_mtime = first["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["path"] == "api.yaml")
            .unwrap()["mtime"]
            .as_u64()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let rev = commit_file(&mut p, &mut a, &token, &rev, "formatting.yaml", b"user: hi\n".to_vec());
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let rev = commit_file(
            &mut p,
            &mut a,
            &token,
            &rev,
            "presets/中文.json",
            b"{\"name\":\"cn\"}\n".to_vec(),
        );
        let second = p.worker(&mut a, "sync.head", json!({"session_token": token})).unwrap();
        let entries = second["entries"].as_array().unwrap();
        let api_mtime = entries.iter().find(|e| e["path"] == "api.yaml").unwrap()["mtime"].as_u64().unwrap();
        let fmt_mtime = entries.iter().find(|e| e["path"] == "formatting.yaml").unwrap()["mtime"].as_u64().unwrap();
        let cn_mtime = entries.iter().find(|e| e["path"] == "presets/中文.json").unwrap()["mtime"].as_u64().unwrap();
        assert_eq!(api_mtime, first_mtime, "unchanged file keeps its path commit time");
        assert!(fmt_mtime > api_mtime, "newly changed file gets the newer commit time: {api_mtime} vs {fmt_mtime}");
        assert!(cn_mtime > fmt_mtime, "non-ASCII path gets its own path commit time: {fmt_mtime} vs {cn_mtime}");
        // A stale .lock left by a killed git child is cleaned before the next
        // head instead of breaking every later fetch/ref update.
        let stale = base.join("data").join("remote");
        let _ = stale;
        let session = p.sessions.get(&token).unwrap();
        let lock = session.repo.join("refs").join("tarpi").join("remote.lock");
        std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
        std::fs::write(&lock, b"stale").unwrap();
        let head_again = p.worker(&mut a, "sync.head", json!({"session_token": token})).unwrap();
        assert_eq!(head_again["revision"], rev);
        assert!(!lock.exists(), "stale git lock is removed before head");
        p.worker(&mut a, "sync.close", json!({"session_token": token})).unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }

}
