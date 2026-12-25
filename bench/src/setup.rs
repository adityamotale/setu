//! Shallow-clone and pin OSS benchmark repositories listed in `bench/repos.json`.
//!
//! Preserves existing pinned checkouts without network calls when `HEAD` already
//! matches the manifest commit SHA.

use std::collections::HashSet;
use std::path::Path;
use std::process::{Command, Output};

use crate::{RepoEntry, load_manifest, repo_root};

struct SetupArgs {
    repos: String,
    pin: bool,
}

fn parse_args(args: &[String]) -> Result<SetupArgs, String> {
    let mut repos = "all".to_string();
    let mut pin = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--repos" => {
                i += 1;
                repos = args.get(i).cloned().ok_or("missing value for --repos")?;
            }
            "--pin" => pin = true,
            "-h" | "--help" => {
                return Err("usage: setu-bench setup [--repos all|<csv>] [--pin]".to_string());
            }
            other => return Err(format!("unknown argument for setup: {other}")),
        }
        i += 1;
    }
    Ok(SetupArgs { repos, pin })
}

fn run_git(args: &[&str], cwd: Option<&Path>) -> Result<Output, String> {
    let mut cmd = Command::new("git");
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.output().map_err(|e| format!("failed to run git: {e}"))
}

fn stdout_trimmed(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn stderr_trimmed(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).trim().to_string()
}

fn clone_or_checkout(root: &Path, entry: &RepoEntry, pin: bool) -> (bool, Option<String>, String) {
    let Some(url) = entry.url.as_deref() else {
        return (true, entry.commit.clone(), "local repo".to_string());
    };

    let target = root.join(&entry.path);
    let commit = entry.commit.as_deref().unwrap_or("").trim().to_string();
    let is_pinned = !commit.is_empty() && !commit.eq_ignore_ascii_case("HEAD");

    if target.join(".git").is_dir()
        && let Ok(head_res) = run_git(&["rev-parse", "HEAD"], Some(&target))
    {
        let head_sha = if head_res.status.success() {
            stdout_trimmed(&head_res)
        } else {
            "".into()
        };
        if is_pinned && head_sha == commit {
            return (true, Some(head_sha), "already at pinned commit".to_string());
        }
        if !is_pinned && !head_sha.is_empty() {
            let note = if pin {
                "existing clone pinned"
            } else {
                "already cloned"
            };
            return (true, Some(head_sha), note.to_string());
        }
    }

    if let Some(parent) = target.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        return (
            false,
            None,
            format!("failed to create parent dir {}: {e}", parent.display()),
        );
    }
    if target.exists() && !target.join(".git").is_dir() {
        return (
            false,
            None,
            format!("target exists and is not a git repo: {}", target.display()),
        );
    }

    if is_pinned {
        if !target.exists() {
            if let Err(e) = std::fs::create_dir_all(&target) {
                return (
                    false,
                    None,
                    format!("failed to create {}: {e}", target.display()),
                );
            }
            match run_git(&["init"], Some(&target)) {
                Ok(res) if res.status.success() => {}
                Ok(res) => {
                    return (
                        false,
                        None,
                        format!("git init failed: {}", stderr_trimmed(&res)),
                    );
                }
                Err(e) => return (false, None, e),
            }
            match run_git(&["remote", "add", "origin", url], Some(&target)) {
                Ok(res) if res.status.success() => {}
                Ok(res) => {
                    return (
                        false,
                        None,
                        format!("git remote add failed: {}", stderr_trimmed(&res)),
                    );
                }
                Err(e) => return (false, None, e),
            }
        }
        match run_git(&["fetch", "--depth", "1", "origin", &commit], Some(&target)) {
            Ok(res) if res.status.success() => {}
            Ok(res) => {
                return (
                    false,
                    None,
                    format!("git fetch failed: {}", stderr_trimmed(&res)),
                );
            }
            Err(e) => return (false, None, e),
        }
        match run_git(&["checkout", "FETCH_HEAD"], Some(&target)) {
            Ok(res) if res.status.success() => {}
            Ok(res) => {
                return (
                    false,
                    None,
                    format!("git checkout failed: {}", stderr_trimmed(&res)),
                );
            }
            Err(e) => return (false, None, e),
        }
        return (true, Some(commit), "checked out pinned commit".to_string());
    }

    let target_str = target.display().to_string();
    match run_git(&["clone", "--depth", "1", url, &target_str], None) {
        Ok(res) if res.status.success() => {}
        Ok(res) => {
            return (
                false,
                None,
                format!("git clone failed: {}", stderr_trimmed(&res)),
            );
        }
        Err(e) => return (false, None, e),
    }
    match run_git(&["rev-parse", "HEAD"], Some(&target)) {
        Ok(res) if res.status.success() => {
            (true, Some(stdout_trimmed(&res)), "shallow-cloned".into())
        }
        Ok(res) => (
            false,
            None,
            format!("git rev-parse HEAD failed: {}", stderr_trimmed(&res)),
        ),
        Err(e) => (false, None, e),
    }
}

pub(crate) fn run(raw_args: &[String]) -> u8 {
    let args = match parse_args(raw_args) {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("{msg}");
            return 2;
        }
    };
    let root = repo_root();
    let mut manifest = match load_manifest(&root) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };

    let selected: Option<HashSet<String>> = if args.repos == "all" {
        None
    } else {
        Some(
            args.repos
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect(),
        )
    };

    let mut matched = 0usize;
    let mut failures = 0usize;
    let mut changed = false;

    for entry in &mut manifest.repos {
        if let Some(ref set) = selected
            && !set.contains(&entry.id)
        {
            continue;
        }
        matched += 1;
        let (ok, sha, note) = clone_or_checkout(&root, entry, args.pin);
        if ok {
            let sha_display = sha.as_deref().unwrap_or("n/a");
            println!("[ok] {}: {} ({sha_display})", entry.id, note);
            if args.pin
                && entry.url.is_some()
                && let Some(ref resolved) = sha
                && entry.commit.as_deref() != Some(resolved.as_str())
            {
                entry.commit = Some(resolved.clone());
                changed = true;
            }
        } else {
            failures += 1;
            eprintln!("[fail] {}: {}", entry.id, note);
        }
    }

    if matched == 0 {
        eprintln!("error: no matching repos for --repos {}", args.repos);
        return 2;
    }

    if changed {
        let manifest_path = root.join("bench/repos.json");
        match serde_json::to_string_pretty(&manifest) {
            Ok(mut text) => {
                text.push('\n');
                if let Err(e) = std::fs::write(&manifest_path, text) {
                    eprintln!("error: failed to write {}: {e}", manifest_path.display());
                    return 1;
                }
                println!("updated pinned commits in {}", manifest_path.display());
            }
            Err(e) => {
                eprintln!("error: failed to serialize manifest: {e}");
                return 1;
            }
        }
    }

    if failures > 0 {
        eprintln!(
            "completed with {failures} failure(s); if outbound network is unavailable, \
             run `setu-bench setup --pin` in an environment with network access."
        );
        return 1;
    }
    0
}
