//! Awareness between chats that work in the same folder.
//!
//! Every local session registers here with its repository root, whether it is working right now,
//! and the files it edited. The session actor uses this to
//!   * tell Claude which other sessions share the folder (hook `additionalContext`), and
//!   * stop git commands that would discard, stage or move another session's unfinished work.
//!
//! Limits: only sessions running inside this app are known, and only edits made through the
//! edit tools are attributed to a session (not files rewritten by a shell command).

use crate::process_ext::HideConsole;
use crate::storage;
use once_cell::sync::Lazy;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

const HOOK_TOOL: &str = "ocv_neighbors_tool";
const HOOK_PROMPT: &str = "ocv_neighbors_prompt";
const GIT_STATUS_TIMEOUT: Duration = Duration::from_secs(3);
/// Files listed per session in messages.
const MAX_LISTED_FILES: usize = 8;
const MAX_LABEL_CHARS: usize = 80;

// ── Registry ──

struct Entry {
    token: u64,
    root: PathBuf,
    is_git: bool,
    busy: bool,
    /// Normalized path → (path as shown, last edit).
    files: HashMap<String, (String, Instant)>,
}

static REGISTRY: Lazy<Mutex<HashMap<String, Entry>>> = Lazy::new(|| Mutex::new(HashMap::new()));
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

fn registry() -> MutexGuard<'static, HashMap<String, Entry>> {
    REGISTRY.lock().unwrap_or_else(|e| e.into_inner())
}

/// A session's registration; dropping it removes the session, however the actor ends.
pub struct Presence {
    run_id: String,
    token: u64,
    cwd: PathBuf,
    root: PathBuf,
    /// Working neighbours this session has already been told about.
    announced: HashSet<String>,
}

impl Drop for Presence {
    fn drop(&mut self) {
        let mut map = registry();
        // A restarted session replaces the entry before the old actor is gone.
        if map.get(&self.run_id).is_some_and(|e| e.token == self.token) {
            map.remove(&self.run_id);
        }
    }
}

/// Another session with a stake in the folder: working now, or idle with uncommitted edits.
#[derive(Debug, Clone)]
struct Neighbor {
    run_id: String,
    label: String,
    busy: bool,
    /// (normalized, shown relative to the root), most recent first.
    files: Vec<(String, String)>,
}

/// What to do with a tool call.
#[derive(Debug, PartialEq)]
enum Verdict {
    Pass,
    /// Let the user decide.
    Ask(String),
    /// Refuse, telling Claude how to do it safely.
    Deny(String),
}

/// The hooks to request in the CLI `initialize` message.
pub fn hooks_config() -> Value {
    json!({
        "PreToolUse": [{
            "matcher": "Bash|PowerShell|Edit|MultiEdit|Write|NotebookEdit",
            "hookCallbackIds": [HOOK_TOOL],
        }],
        "UserPromptSubmit": [{ "hookCallbackIds": [HOOK_PROMPT] }],
    })
}

/// True when a `hook_callback` control request was registered by this module.
pub fn owns_callback(request: &Value) -> bool {
    matches!(
        request.get("callback_id").and_then(Value::as_str),
        Some(HOOK_TOOL | HOOK_PROMPT)
    )
}

impl Presence {
    pub fn register(run_id: &str, cwd: &str) -> Self {
        let cwd = lexical(Path::new(cwd));
        let git_root = git_root(&cwd);
        let root = git_root.clone().unwrap_or_else(|| cwd.clone());
        let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
        registry().insert(
            run_id.to_string(),
            Entry {
                token,
                root: root.clone(),
                is_git: git_root.is_some(),
                busy: false,
                files: HashMap::new(),
            },
        );
        Self {
            run_id: run_id.to_string(),
            token,
            cwd,
            root,
            announced: HashSet::new(),
        }
    }

    pub fn set_busy(&self, busy: bool) {
        if let Some(entry) = registry().get_mut(&self.run_id) {
            entry.busy = busy;
        }
    }

    /// Answer one of our hook callbacks. `{}` means "no opinion".
    /// The second value is the tool_use_id when the user must decide.
    pub async fn on_hook(&mut self, request: &Value) -> (Value, Option<String>) {
        let input = request.get("input").unwrap_or(&Value::Null);
        if request.get("callback_id").and_then(Value::as_str) == Some(HOOK_PROMPT) {
            let neighbors = self.neighbors().await;
            self.announced = busy_ids(&neighbors);
            if neighbors.is_empty() {
                return (json!({}), None);
            }
            return (context("UserPromptSubmit", &describe(&neighbors)), None);
        }

        let tool_input = input.get("tool_input").unwrap_or(&Value::Null);
        let base = input
            .get("cwd")
            .and_then(Value::as_str)
            .map(|c| lexical(Path::new(c)))
            .unwrap_or_else(|| self.cwd.clone());
        let edited = tool_input
            .get("file_path")
            .or_else(|| tool_input.get("notebook_path"))
            .and_then(Value::as_str);
        if let Some(path) = edited {
            self.record_edit(&base, path);
        }

        if !self.has_company() {
            return (json!({}), None);
        }
        let command = tool_input.get("command").and_then(Value::as_str);
        let risks = command.map_or_else(Vec::new, |c| git_risks(c, &base, &self.root));
        let unannounced = !self.busy_company().is_subset(&self.announced);
        if risks.is_empty() && !unannounced {
            return (json!({}), None);
        }

        let neighbors = self.neighbors().await;
        match judge(&risks, &neighbors, &self.own_files()) {
            Verdict::Ask(reason) => {
                let id = request
                    .get("tool_use_id")
                    .or_else(|| input.get("tool_use_id"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                (decision("ask", &reason), id)
            }
            Verdict::Deny(reason) => (decision("deny", &reason), None),
            // A session started while this one was mid-turn: mention it now.
            Verdict::Pass if unannounced && !neighbors.is_empty() => {
                self.announced.extend(busy_ids(&neighbors));
                (context("PreToolUse", &describe(&neighbors)), None)
            }
            Verdict::Pass => (json!({}), None),
        }
    }

    fn record_edit(&self, base: &Path, path: &str) {
        let full = lexical(&base.join(native(path)));
        let key = key(&full);
        if !inside(&key, &self::key(&self.root)) {
            return;
        }
        if let Some(entry) = registry().get_mut(&self.run_id) {
            let shown = relative(&full, &self.root);
            entry.files.insert(key, (shown, Instant::now()));
        }
    }

    fn own_files(&self) -> Vec<String> {
        registry()
            .get(&self.run_id)
            .map(|e| list_files(e).into_iter().map(|(_, shown)| shown).collect())
            .unwrap_or_default()
    }

    fn has_company(&self) -> bool {
        let root = key(&self.root);
        registry()
            .iter()
            .any(|(id, e)| *id != self.run_id && key(&e.root) == root)
    }

    fn busy_company(&self) -> HashSet<String> {
        let root = key(&self.root);
        registry()
            .iter()
            .filter(|(id, e)| **id != self.run_id && e.busy && key(&e.root) == root)
            .map(|(id, _)| id.clone())
            .collect()
    }

    async fn neighbors(&self) -> Vec<Neighbor> {
        let root = key(&self.root);
        let (mut found, is_git) = {
            let map = registry();
            let found: Vec<Neighbor> = map
                .iter()
                .filter(|(id, e)| **id != self.run_id && key(&e.root) == root)
                .map(|(id, e)| Neighbor {
                    run_id: id.clone(),
                    label: String::new(),
                    busy: e.busy,
                    files: list_files(e),
                })
                .collect();
            (found, map.get(&self.run_id).is_some_and(|e| e.is_git))
        };
        if found.iter().any(|n| !n.files.is_empty()) {
            if is_git {
                // Committed or reverted files are no longer at risk. If git does not answer,
                // keep them all: a needless question is better than lost work.
                if let Some(dirty) = dirty_files(&self.root).await {
                    for n in &mut found {
                        n.files.retain(|(key, _)| dirty.contains(key));
                    }
                }
            } else {
                // Without git there is no telling when idle work is finished.
                found.retain(|n| n.busy);
            }
        }
        found.retain(|n| n.busy || !n.files.is_empty());
        for n in &mut found {
            n.label = label(&n.run_id);
        }
        found.sort_by(|a, b| a.label.cmp(&b.label));
        found
    }
}

fn busy_ids(neighbors: &[Neighbor]) -> HashSet<String> {
    neighbors
        .iter()
        .filter(|n| n.busy)
        .map(|n| n.run_id.clone())
        .collect()
}

fn list_files(entry: &Entry) -> Vec<(String, String)> {
    let mut files: Vec<_> = entry.files.iter().collect();
    files.sort_by_key(|(_, (_, at))| std::cmp::Reverse(*at));
    files
        .into_iter()
        .map(|(key, (shown, _))| (key.clone(), shown.clone()))
        .collect()
}

async fn dirty_files(root: &Path) -> Option<HashSet<String>> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(["status", "--porcelain", "-z", "--no-renames", "-uall"])
        .current_dir(root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(std::process::Stdio::null())
        .hide_console()
        .kill_on_drop(true);
    let output = tokio::time::timeout(GIT_STATUS_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&output.stdout)
            .split('\0')
            .filter_map(|line| line.get(3..))
            .map(|path| key(&lexical(&root.join(path))))
            .collect(),
    )
}

// ── Wording ──

/// The chat's title, or the start of its first prompt while it has none.
fn label(run_id: &str) -> String {
    let Some(meta) = storage::runs::get_run(run_id) else {
        return "untitled chat".to_string();
    };
    clean_label(meta.name.as_deref().unwrap_or(&meta.prompt))
}

/// One short line, with anything that looks like a pasted credential left out.
fn clean_label(text: &str) -> String {
    let words: Vec<&str> = text
        .split_whitespace()
        .map(|w| {
            let secret = w.len() >= 20
                && !w.contains(['/', '\\'])
                && w.chars().any(|c| c.is_ascii_digit())
                && w.chars().any(|c| c.is_ascii_alphabetic());
            if secret {
                "•••"
            } else {
                w
            }
        })
        .collect();
    let line = words.join(" ").replace('"', "'");
    if line.is_empty() {
        return "untitled chat".to_string();
    }
    if line.chars().count() <= MAX_LABEL_CHARS {
        return line;
    }
    let short: String = line.chars().take(MAX_LABEL_CHARS).collect();
    format!("{}…", short.trim_end())
}

fn join_files<'a>(files: impl ExactSizeIterator<Item = &'a String>) -> String {
    let total = files.len();
    let mut shown: Vec<String> = files.take(MAX_LISTED_FILES).cloned().collect();
    if total > shown.len() {
        shown.push(format!("and {} more", total - shown.len()));
    }
    shown.join(", ")
}

fn summary(n: &Neighbor) -> String {
    let state = if n.busy {
        "working now"
    } else {
        "idle, uncommitted changes"
    };
    if n.files.is_empty() {
        format!("\"{}\" ({state})", n.label)
    } else {
        let files = join_files(
            n.files
                .iter()
                .map(|(_, s)| s)
                .collect::<Vec<_>>()
                .into_iter(),
        );
        format!("\"{}\" ({state}; edited: {files})", n.label)
    }
}

fn describe(neighbors: &[Neighbor]) -> String {
    let list: Vec<String> = neighbors
        .iter()
        .map(|n| format!("- {}", summary(n)))
        .collect();
    format!(
        "Other coding sessions of the same user share this folder (reported by the app, chat \
         titles in quotes):\n{}\n\
         Files may therefore change without you touching them. That is expected: do not revert, \
         fix, stage or commit their changes, and do not investigate them as a mystery. If a build \
         or test fails because of their unfinished files, say so instead of repairing it. Stage \
         and commit only files you changed, by explicit path. Mention this to the user only when \
         it matters for the task.",
        list.join("\n")
    )
}

fn context(event: &str, text: &str) -> Value {
    json!({ "hookSpecificOutput": { "hookEventName": event, "additionalContext": text } })
}

fn decision(kind: &str, reason: &str) -> Value {
    json!({ "hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "permissionDecision": kind,
        "permissionDecisionReason": reason,
    } })
}

// ── Git command analysis ──

/// Why a git command can hurt other sessions in the folder.
#[derive(Debug, Clone, PartialEq)]
enum Risk {
    /// Changes or discards the whole working tree, index or branch.
    Tree(String),
    /// Stages or commits everyone's changes.
    StagesAll(String),
    /// Acts on these paths only (normalized).
    Paths(String, Vec<String>),
}

fn judge(risks: &[Risk], neighbors: &[Neighbor], own: &[String]) -> Verdict {
    if neighbors.is_empty() {
        return Verdict::Pass;
    }
    let who = |list: &[&Neighbor]| {
        list.iter()
            .map(|n| summary(n))
            .collect::<Vec<_>>()
            .join("; ")
    };
    let all: Vec<&Neighbor> = neighbors.iter().collect();
    let mut staging = None;
    for risk in risks {
        match risk {
            Risk::Tree(cmd) => {
                return Verdict::Ask(format!(
                    "`{cmd}` affects the whole folder, which other sessions are using: {}. \
                     Their unfinished work could be lost or moved.",
                    who(&all)
                ));
            }
            Risk::Paths(cmd, paths) => {
                let hit: Vec<&Neighbor> = neighbors
                    .iter()
                    .filter(|n| {
                        n.files
                            .iter()
                            .any(|(file, _)| paths.iter().any(|p| inside(file, p)))
                    })
                    .collect();
                if !hit.is_empty() {
                    return Verdict::Ask(format!(
                        "`{cmd}` touches files another session is editing: {}.",
                        who(&hit)
                    ));
                }
            }
            Risk::StagesAll(cmd) => staging = Some(cmd),
        }
    }
    match staging {
        Some(cmd) => {
            let own = if own.is_empty() {
                String::new()
            } else {
                format!(" Files you edited: {}.", join_files(own.iter()))
            };
            Verdict::Deny(format!(
                "Not run: `{cmd}` would also include changes of other sessions in this folder: \
                 {}. Stage only your own files by explicit path (`git add -- <file>...`), then \
                 commit without -a.{own}",
                who(&all)
            ))
        }
        None => Verdict::Pass,
    }
}

/// Split a shell command line into simple commands made of words. Quotes group words; this is
/// deliberately not a full shell parser.
fn split_commands(line: &str) -> Vec<Vec<String>> {
    let mut commands = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word: Option<String> = None;
    let mut quote: Option<char> = None;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else if c == '\\' && q == '"' && chars.peek() == Some(&'"') {
                word.get_or_insert_with(String::new).push('"');
                chars.next();
            } else {
                word.get_or_insert_with(String::new).push(c);
            }
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                word.get_or_insert_with(String::new);
            }
            // Escaped space or quote belongs to the word; other backslashes are Windows paths.
            '\\' if matches!(chars.peek(), Some(' ' | '\'' | '"')) => {
                word.get_or_insert_with(String::new).extend(chars.next());
            }
            // Line continuation
            '\\' if chars.peek() == Some(&'\n') => {
                chars.next();
            }
            ';' | '&' | '|' | '\n' | '(' | ')' | '{' | '}' => {
                words.extend(word.take());
                if !words.is_empty() {
                    commands.push(std::mem::take(&mut words));
                }
            }
            c if c.is_whitespace() => words.extend(word.take()),
            c => word.get_or_insert_with(String::new).push(c),
        }
    }
    words.extend(word.take());
    if !words.is_empty() {
        commands.push(words);
    }
    commands
}

fn program_name(word: &str) -> String {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let name = name.to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

/// Risky git commands in a shell line that act on the repository at `root`.
fn git_risks(line: &str, cwd: &Path, root: &Path) -> Vec<Risk> {
    let mut risks = Vec::new();
    collect_risks(line, cwd.to_path_buf(), root, 0, &mut risks);
    risks
}

fn collect_risks(line: &str, mut cwd: PathBuf, root: &Path, depth: u8, risks: &mut Vec<Risk>) {
    for words in split_commands(line) {
        // Skip `VAR=x` assignments and transparent wrappers.
        let start = words
            .iter()
            .position(|w| {
                !(w.contains('=') && !w.starts_with('-'))
                    && !matches!(
                        w.as_str(),
                        "sudo" | "env" | "command" | "time" | "exec" | "$"
                    )
            })
            .unwrap_or(words.len());
        let Some((program, args)) = words[start..].split_first() else {
            continue;
        };
        match program_name(program).as_str() {
            "cd" | "pushd" | "set-location" => {
                if let Some(dir) = args.iter().find(|a| !a.starts_with('-')) {
                    cwd = lexical(&cwd.join(native(dir)));
                }
            }
            "bash" | "sh" | "zsh" | "cmd" | "powershell" | "pwsh" if depth < 2 => {
                let script = args.iter().position(|a| {
                    let a = a.to_ascii_lowercase();
                    a == "/c" || a == "-command" || (a.starts_with('-') && a.ends_with('c'))
                });
                if let Some(at) = script {
                    let inner = args[at + 1..].join(" ");
                    collect_risks(&inner, cwd.clone(), root, depth + 1, risks);
                }
            }
            "git" => risks.extend(git_risk(args, &cwd, root)),
            _ => {}
        }
    }
}

fn git_risk(args: &[String], cwd: &Path, root: &Path) -> Option<Risk> {
    // Global options before the subcommand
    let mut dir = cwd.to_path_buf();
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        match arg.as_str() {
            "-C" => {
                dir = lexical(&dir.join(native(args.get(i + 1)?)));
                i += 2;
            }
            "-c" | "--git-dir" | "--work-tree" | "--namespace" => i += 2,
            a if a.starts_with('-') => i += 1,
            _ => break,
        }
    }
    let sub = args.get(i)?.as_str();
    let rest = &args[i + 1..];
    // Another repository is none of our business.
    let target = git_root(&dir).unwrap_or_else(|| dir.clone());
    if key(&target) != key(root) {
        return None;
    }

    let shown = clean_label(&format!("git {}", args[i..].join(" ")));
    let has = |flags: &[&str]| rest.iter().any(|a| flags.contains(&a.as_str()));
    // Short flags may be combined: -am, -fd
    let has_short = |flag: char| {
        rest.iter()
            .take_while(|a| *a != "--")
            .any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains(flag))
    };
    let resolve = |p: &String| key(&lexical(&dir.join(native(p.trim_end_matches(['*'])))));
    let after_dashes = || {
        let at = rest.iter().position(|a| a == "--")?;
        Some(rest[at + 1..].iter().map(resolve).collect::<Vec<_>>())
    };
    let plain_paths = || {
        rest.iter()
            .filter(|a| !a.starts_with('-'))
            .map(resolve)
            .collect::<Vec<_>>()
    };
    let covers_root = |paths: &[String]| paths.iter().any(|p| inside(&key(root), p));
    let tree = Some(Risk::Tree(shown.clone()));
    let on_paths = |paths: Vec<String>| {
        if covers_root(&paths) {
            Some(Risk::Tree(shown.clone()))
        } else {
            Some(Risk::Paths(shown.clone(), paths))
        }
    };

    match sub {
        "reset" => {
            let moves = has(&["--hard", "--merge", "--keep", "--soft", "--mixed"])
                || rest
                    .iter()
                    .take_while(|a| *a != "--")
                    .any(|a| a.contains('~') || a.contains('^') || a.starts_with("origin/"));
            if moves {
                tree
            } else {
                None
            }
        }
        "stash" => match rest.first().map(String::as_str) {
            Some("list" | "show" | "create" | "store") => None,
            _ => tree,
        },
        "checkout" => match after_dashes() {
            Some(paths) if !paths.is_empty() => on_paths(paths),
            _ => tree,
        },
        "switch" | "rebase" | "merge" | "pull" | "cherry-pick" | "revert" | "am" => tree,
        "restore" => on_paths(after_dashes().unwrap_or_else(plain_paths)),
        "rm" | "mv" => on_paths(after_dashes().unwrap_or_else(plain_paths)),
        "clean" => {
            let dry_run = has(&["--dry-run"]) || has_short('n');
            if !dry_run && (has(&["--force"]) || has_short('f')) {
                tree
            } else {
                None
            }
        }
        "add" | "stage" => {
            let paths = after_dashes().unwrap_or_else(plain_paths);
            let everything = has(&["--all", "--update", ":/"]) || has_short('A') || has_short('u');
            if (everything && paths.is_empty()) || has(&[":/"]) || covers_root(&paths) {
                Some(Risk::StagesAll(shown))
            } else {
                Some(Risk::Paths(shown, paths))
            }
        }
        "commit" => {
            if has(&["--all"]) || short_flag_before_value(rest, 'a') {
                Some(Risk::StagesAll(shown))
            } else if has(&["--amend"]) {
                tree
            } else {
                None
            }
        }
        _ => None,
    }
}

/// `-a` / `-am` in `git commit`, without mistaking the message of `-m "..."` for flags.
fn short_flag_before_value(args: &[String], flag: char) -> bool {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--" {
            return false;
        }
        if arg.starts_with('-') && !arg.starts_with("--") {
            // Letters after a value-taking flag are its value (-mfoo).
            for c in arg.chars().skip(1) {
                if c == flag {
                    return true;
                }
                if matches!(c, 'm' | 'F' | 'C' | 'c' | 't') {
                    if arg.ends_with(c) {
                        iter.next();
                    }
                    break;
                }
            }
        } else if matches!(arg.as_str(), "--message" | "--file" | "--author" | "--date") {
            iter.next();
        }
    }
    false
}

// ── Paths ──

/// Git Bash spells `C:\x` as `/c/x`.
fn native(path: &str) -> String {
    let bytes = path.as_bytes();
    if cfg!(windows)
        && bytes.len() >= 2
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && (bytes.len() == 2 || bytes[2] == b'/')
    {
        return format!("{}:/{}", bytes[1] as char, path.get(3..).unwrap_or(""));
    }
    path.to_string()
}

/// Resolve `.` and `..` without touching the disk.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Comparable form of a path (case-insensitive on Windows).
fn key(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = text.trim_end_matches('/');
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text.to_string()
    }
}

/// Whether `path` is `dir` or lies below it (both normalized).
fn inside(path: &str, dir: &str) -> bool {
    path.strip_prefix(dir)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn relative(path: &Path, root: &Path) -> String {
    let full = path.to_string_lossy().replace('\\', "/");
    let skip = key(root).chars().count();
    let rest: String = full.chars().skip(skip).collect();
    rest.trim_start_matches('/').to_string()
}

fn git_root(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find(|d| d.join(".git").exists())
        .map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = lexical(tmp.path());
        let ok = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        std::fs::create_dir(root.join("src")).unwrap();
        (tmp, root)
    }

    fn neighbor(root: &Path, busy: bool, files: &[&str]) -> Neighbor {
        Neighbor {
            run_id: "other".into(),
            label: "CI setup".into(),
            busy,
            files: files
                .iter()
                .map(|f| (key(&root.join(f)), f.to_string()))
                .collect(),
        }
    }

    fn verdict(line: &str, root: &Path) -> &'static str {
        let others = [neighbor(root, true, &["src/theirs.rs"])];
        match judge(&git_risks(line, root, root), &others, &[]) {
            Verdict::Pass => "pass",
            Verdict::Ask(_) => "ask",
            Verdict::Deny(_) => "deny",
        }
    }

    #[test]
    fn classifies_git_commands() {
        let (_tmp, root) = repo();
        let cases = [
            // whole tree: the user decides
            ("git reset --hard", "ask"),
            ("git reset HEAD~1", "ask"),
            ("git stash", "ask"),
            ("git stash pop", "ask"),
            ("git checkout .", "ask"),
            ("git checkout main", "ask"),
            ("git checkout -- .", "ask"),
            ("git switch -c feature", "ask"),
            ("git restore .", "ask"),
            ("git clean -fd", "ask"),
            ("git pull --rebase", "ask"),
            ("git commit --amend --no-edit", "ask"),
            // someone else's file
            ("git restore src/theirs.rs", "ask"),
            ("git checkout -- src/theirs.rs", "ask"),
            ("git add src/theirs.rs", "ask"),
            ("git add src", "ask"),
            // sweeping up everything: redirected without bothering the user
            ("git add -A", "deny"),
            ("git add .", "deny"),
            ("git add --all", "deny"),
            ("git commit -am 'wip'", "deny"),
            ("git commit -a -m wip", "deny"),
            // harmless
            ("git status", "pass"),
            ("git diff HEAD~1", "pass"),
            ("git log --oneline -5", "pass"),
            ("git stash list", "pass"),
            ("git clean -nfd", "pass"),
            ("git reset src/mine.rs", "pass"),
            ("git add src/mine.rs", "pass"),
            ("git add -A src/mine.rs", "pass"),
            ("git restore --staged src/mine.rs", "pass"),
            ("git commit -m 'git reset --hard -a'", "pass"),
            ("git commit -m \"fix; git stash\"", "pass"),
            ("git push origin main", "pass"),
            ("echo git reset --hard", "pass"),
            ("cargo test", "pass"),
        ];
        for (line, expected) in cases {
            assert_eq!(verdict(line, &root), expected, "{line}");
        }
    }

    #[test]
    fn sees_through_shell_syntax() {
        let (_tmp, root) = repo();
        for line in [
            "npm test && git reset --hard",
            "cd src; git stash",
            "GIT_PAGER=cat git -c core.x=y reset --hard",
            "bash -c 'git reset --hard'",
            "git.exe reset --hard",
            "echo hi\ngit stash",
            "(git stash)",
        ] {
            assert_eq!(verdict(line, &root), "ask", "{line}");
        }
        // Relative paths follow `cd`
        assert_eq!(verdict("cd src && git restore theirs.rs", &root), "ask");
        assert_eq!(verdict("cd src && git restore mine.rs", &root), "pass");
    }

    #[test]
    fn ignores_other_repositories() {
        let (_tmp, root) = repo();
        let (_tmp2, other) = repo();
        let dir = other.to_string_lossy().replace('\\', "/");
        assert_eq!(
            verdict(&format!("git -C \"{dir}\" reset --hard"), &root),
            "pass"
        );
        assert_eq!(
            verdict(&format!("cd \"{dir}\" && git reset --hard"), &root),
            "pass"
        );
    }

    #[test]
    fn nobody_around_means_no_interference() {
        let (_tmp, root) = repo();
        let risks = git_risks("git reset --hard && git add -A", &root, &root);
        assert_eq!(risks.len(), 2);
        assert_eq!(judge(&risks, &[], &[]), Verdict::Pass);
    }

    #[test]
    fn deny_reason_lists_own_files() {
        let (_tmp, root) = repo();
        let risks = git_risks("git add -A", &root, &root);
        let own = ["src/mine.rs".to_string()];
        let Verdict::Deny(reason) = judge(&risks, &[neighbor(&root, true, &[])], &own) else {
            panic!("expected deny");
        };
        assert!(reason.contains("CI setup") && reason.contains("src/mine.rs"));
    }

    #[test]
    fn labels_are_short_and_hide_credentials() {
        assert_eq!(clean_label("  fix\nlogin "), "fix login");
        assert_eq!(
            clean_label("use ATATT3xFfGF0abcdefgh1234 now"),
            "use ••• now"
        );
        assert_eq!(clean_label(""), "untitled chat");
        assert!(clean_label(&"слово ".repeat(100)).chars().count() <= MAX_LABEL_CHARS + 1);
    }

    fn hook(callback: &str, cwd: &Path, tool_input: Value) -> Value {
        json!({
            "callback_id": callback,
            "tool_use_id": "t1",
            "input": { "cwd": cwd.to_string_lossy(), "tool_input": tool_input },
        })
    }

    #[tokio::test]
    async fn sessions_see_each_other_until_work_is_committed() {
        let (_tmp, root) = repo();
        let cwd = root.to_string_lossy().to_string();
        let mut a = Presence::register("nb-test-a", &cwd);
        let sub = root.join("src").to_string_lossy().to_string();
        let mut b = Presence::register("nb-test-b", &sub);
        let reset = hook(HOOK_TOOL, &root, json!({"command": "git reset --hard"}));
        let prompt = hook(HOOK_PROMPT, &root, Value::Null);

        // B is idle and has changed nothing: no noise, no questions.
        assert_eq!(a.on_hook(&prompt).await, (json!({}), None));
        assert_eq!(a.on_hook(&reset).await, (json!({}), None));

        // B starts while A is mid-turn: A hears about it once.
        b.set_busy(true);
        let read = hook(HOOK_TOOL, &root, json!({"command": "ls"}));
        let (first, _) = a.on_hook(&read).await;
        assert!(first["hookSpecificOutput"]["additionalContext"].is_string());
        assert_eq!(a.on_hook(&read).await, (json!({}), None));

        // B edits a file and goes idle without committing: still protected.
        std::fs::write(root.join("src/b.rs"), "x").unwrap();
        b.on_hook(&hook(
            HOOK_TOOL,
            &root.join("src"),
            json!({"file_path": "b.rs"}),
        ))
        .await;
        b.set_busy(false);
        let (answer, id) = a.on_hook(&reset).await;
        assert_eq!(answer["hookSpecificOutput"]["permissionDecision"], "ask");
        assert!(answer.to_string().contains("src/b.rs"));
        assert_eq!(id.as_deref(), Some("t1"));

        // The file is gone from `git status`: nothing left to protect.
        std::fs::remove_file(root.join("src/b.rs")).unwrap();
        assert_eq!(a.on_hook(&reset).await, (json!({}), None));

        // B's session ends.
        b.set_busy(true);
        drop(b);
        assert_eq!(a.on_hook(&reset).await, (json!({}), None));
    }

    #[test]
    fn replaced_session_keeps_its_new_registration() {
        let old = Presence::register("nb-test-replaced", "/nowhere/x");
        let new = Presence::register("nb-test-replaced", "/nowhere/x");
        drop(old);
        assert!(registry().contains_key("nb-test-replaced"));
        drop(new);
        assert!(!registry().contains_key("nb-test-replaced"));
    }
}
