//! Manifest-based project-root detection bounded by `repo_root`.
//!
//! Walks upward from the file's directory without ever escaping `repo_root`. For Cargo
//! workspaces and Go workspaces, prefers the highest workspace root inside `repo_root` so a
//! single language server instance serves the workspace.

use std::path::{Path, PathBuf};

use crate::types::Language;

/// Resolves the LSP project root for `file_path` inside `repo_root`.
///
/// Falls back to `repo_root` when `file_path` lies outside `repo_root`, when `lang` has no
/// manifest rules, or when no matching manifest exists inside `repo_root`.
#[allow(dead_code)] // Staged for Task 9b/9c
pub(crate) fn resolve_project_root(repo_root: &Path, file_path: &Path, lang: Language) -> PathBuf {
    let abs_file = if file_path.is_absolute() {
        file_path.to_path_buf()
    } else {
        repo_root.join(file_path)
    };
    let start_dir = if abs_file.is_dir() {
        abs_file.as_path()
    } else {
        abs_file.parent().unwrap_or(repo_root)
    };

    if !start_dir.starts_with(repo_root) {
        return repo_root.to_path_buf();
    }

    match lang {
        Language::Rust => find_rust_root(repo_root, start_dir),
        Language::Python => find_nearest_manifest(
            repo_root,
            start_dir,
            &[
                "pyproject.toml",
                "pyrightconfig.json",
                "setup.py",
                "setup.cfg",
                "requirements.txt",
            ],
        ),
        Language::TypeScript | Language::JavaScript => find_nearest_manifest(
            repo_root,
            start_dir,
            &["tsconfig.json", "jsconfig.json", "package.json"],
        ),
        Language::Go => find_go_root(repo_root, start_dir),
        _ => repo_root.to_path_buf(),
    }
}

fn find_rust_root(repo_root: &Path, start_dir: &Path) -> PathBuf {
    let mut nearest_cargo: Option<PathBuf> = None;
    let mut highest_workspace: Option<PathBuf> = None;

    for dir in start_dir.ancestors() {
        if !dir.starts_with(repo_root) {
            break;
        }
        let manifest = dir.join("Cargo.toml");
        if manifest.is_file() {
            if nearest_cargo.is_none() {
                nearest_cargo = Some(dir.to_path_buf());
            }
            if cargo_toml_has_workspace(&manifest) {
                highest_workspace = Some(dir.to_path_buf());
            }
        }
        if dir == repo_root {
            break;
        }
    }

    highest_workspace
        .or(nearest_cargo)
        .unwrap_or_else(|| repo_root.to_path_buf())
}

fn cargo_toml_has_workspace(path: &Path) -> bool {
    let Ok(contents) = std::fs::read_to_string(path) else {
        return false;
    };
    contents.lines().any(|line| {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') {
            return false;
        }
        trimmed == "[workspace]"
            || trimmed.starts_with("[workspace]")
            || trimmed.starts_with("[workspace.")
    })
}

fn find_go_root(repo_root: &Path, start_dir: &Path) -> PathBuf {
    let mut nearest_mod: Option<PathBuf> = None;
    let mut highest_work: Option<PathBuf> = None;

    for dir in start_dir.ancestors() {
        if !dir.starts_with(repo_root) {
            break;
        }
        if nearest_mod.is_none() && dir.join("go.mod").is_file() {
            nearest_mod = Some(dir.to_path_buf());
        }
        if dir.join("go.work").is_file() {
            highest_work = Some(dir.to_path_buf());
        }
        if dir == repo_root {
            break;
        }
    }

    highest_work
        .or(nearest_mod)
        .unwrap_or_else(|| repo_root.to_path_buf())
}

fn find_nearest_manifest(repo_root: &Path, start_dir: &Path, manifests: &[&str]) -> PathBuf {
    for dir in start_dir.ancestors() {
        if !dir.starts_with(repo_root) {
            break;
        }
        if manifests.iter().any(|name| dir.join(name).is_file()) {
            return dir.to_path_buf();
        }
        if dir == repo_root {
            break;
        }
    }
    repo_root.to_path_buf()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::resolve_project_root;
    use crate::types::Language;

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "setu_roots_test_{label}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_file(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    #[test]
    fn rust_single_crate_and_workspace() {
        let root = temp_dir("rust");
        let crate_dir = root.join("crates/alpha");
        let file = crate_dir.join("src/lib.rs");
        write_file(
            &crate_dir.join("Cargo.toml"),
            "[package]\nname = \"alpha\"\n",
        );
        write_file(&file, "pub fn hi() {}\n");

        assert_eq!(
            resolve_project_root(&root, &file, Language::Rust),
            crate_dir
        );

        // Add workspace root above member crate; should select workspace root
        write_file(
            &root.join("Cargo.toml"),
            "# comment [workspace]\n[workspace]\nmembers = [\"crates/*\"]\n",
        );
        assert_eq!(resolve_project_root(&root, &file, Language::Rust), root);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rust_commented_workspace_is_ignored() {
        let root = temp_dir("rust_comment");
        let member = root.join("member");
        let file = member.join("src/main.rs");
        write_file(&root.join("Cargo.toml"), "# [workspace]\n[package]\n");
        write_file(&member.join("Cargo.toml"), "[package]\nname = \"member\"\n");
        write_file(&file, "fn main() {}\n");

        assert_eq!(resolve_project_root(&root, &file, Language::Rust), member);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn monorepo_nested_ts_and_python_roots() {
        let root = temp_dir("mono");
        write_file(&root.join("package.json"), "{}");
        let web_dir = root.join("apps/web");
        let ts_file = web_dir.join("src/App.tsx");
        write_file(&web_dir.join("tsconfig.json"), "{}");
        write_file(&ts_file, "export const App = () => null;\n");

        assert_eq!(
            resolve_project_root(&root, &ts_file, Language::TypeScript),
            web_dir
        );

        let py_dir = root.join("services/api");
        let py_file = py_dir.join("app/main.py");
        write_file(
            &py_dir.join("pyproject.toml"),
            "[project]\nname = \"api\"\n",
        );
        write_file(&py_file, "def run(): pass\n");

        assert_eq!(
            resolve_project_root(&root, &py_file, Language::Python),
            py_dir
        );

        // Relative file_path works too
        assert_eq!(
            resolve_project_root(
                &root,
                Path::new("services/api/app/main.py"),
                Language::Python
            ),
            py_dir
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn go_workspace_beats_go_mod() {
        let root = temp_dir("go");
        let mod_dir = root.join("services/auth");
        let go_file = mod_dir.join("main.go");
        write_file(&mod_dir.join("go.mod"), "module example.com/auth\n");
        write_file(&go_file, "package main\n");

        assert_eq!(resolve_project_root(&root, &go_file, Language::Go), mod_dir);

        write_file(&root.join("go.work"), "go 1.24\nuse ./services/auth\n");
        assert_eq!(resolve_project_root(&root, &go_file, Language::Go), root);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn never_escapes_repo_root_and_handles_fallbacks() {
        let outer = temp_dir("outer");
        let repo = outer.join("repo");
        let file = repo.join("src/index.ts");
        write_file(&outer.join("tsconfig.json"), "{}");
        write_file(&file, "export const x = 1;\n");

        // Must stop at repo_root instead of picking outer/tsconfig.json
        assert_eq!(
            resolve_project_root(&repo, &file, Language::TypeScript),
            repo
        );

        // File outside repo_root falls back to repo_root
        let outside = outer.join("other/main.rs");
        write_file(&outside, "fn main() {}\n");
        assert_eq!(resolve_project_root(&repo, &outside, Language::Rust), repo);

        // Unsupported language falls back to repo_root
        assert_eq!(resolve_project_root(&repo, &file, Language::Markdown), repo);

        let _ = fs::remove_dir_all(&outer);
    }
}
