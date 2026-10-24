use std::fs;
use std::path::{Path, PathBuf};

#[derive(clap::Subcommand, Clone, Debug)]
pub enum HookCommands {
    /// Install Git hooks (post-checkout and pre-commit) for branch-aware memory
    Install,
    /// Uninstall Heald Git hooks
    Uninstall,
    /// Check the status of installed Git hooks
    Status,
    /// Internal hook triggered by git post-checkout
    OnCheckout {
        prev_head: Option<String>,
        new_head: Option<String>,
        flag: Option<String>,
    },
}

pub fn run(cmd: &HookCommands) {
    match cmd {
        HookCommands::Install => install_hooks(),
        HookCommands::Uninstall => uninstall_hooks(),
        HookCommands::Status => show_status(),
        HookCommands::OnCheckout { prev_head, new_head, flag } => {
            handle_on_checkout(prev_head.as_deref(), new_head.as_deref(), flag.as_deref());
        }
    }
}

pub fn current_git_branch() -> Option<String> {
    let output = std::process::Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()?;
    if output.status.success() {
        let branch = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !branch.is_empty() && branch != "HEAD" {
            return Some(branch);
        }
    }
    None
}

fn get_hooks_dir() -> Result<PathBuf, String> {
    let git_dir = Path::new(".git");
    if !git_dir.exists() {
        return Err("Not inside a Git repository (no .git directory found).".to_string());
    }
    let hooks_dir = git_dir.join("hooks");
    if !hooks_dir.exists() {
        fs::create_dir_all(&hooks_dir).map_err(|e| e.to_string())?;
    }
    Ok(hooks_dir)
}

const POST_CHECKOUT_SCRIPT: &str = r#"#!/bin/sh
# Heald Git Hook: Branch synchronization & memory context
if command -v heald >/dev/null 2>&1; then
    heald hook on-checkout "$1" "$2" "$3"
fi
"#;

const PRE_COMMIT_SCRIPT: &str = r#"#!/bin/sh
# Heald Git Hook: Verify bundle integrity and symbol drift before commit
if command -v heald >/dev/null 2>&1; then
    heald doctor || {
        echo "Heald pre-commit check failed. Resolve issues or commit with --no-verify."
        exit 1
    }
fi
"#;

pub fn install_hooks() {
    let hooks_dir = match get_hooks_dir() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("Error: {}", e);
            std::process::exit(1);
        }
    };

    let post_checkout_path = hooks_dir.join("post-checkout");
    let pre_commit_path = hooks_dir.join("pre-commit");

    // Write post-checkout hook
    if let Err(e) = fs::write(&post_checkout_path, POST_CHECKOUT_SCRIPT) {
        eprintln!("Failed to write post-checkout hook: {}", e);
        std::process::exit(1);
    }
    set_executable(&post_checkout_path);

    // Write pre-commit hook
    if let Err(e) = fs::write(&pre_commit_path, PRE_COMMIT_SCRIPT) {
        eprintln!("Failed to write pre-commit hook: {}", e);
        std::process::exit(1);
    }
    set_executable(&pre_commit_path);

    println!("✓ Successfully installed Heald Git hooks in {}:", hooks_dir.display());
    println!("  • post-checkout: Auto-syncs branch memory context on checkout");
    println!("  • pre-commit: Runs integrity and symbol drift validation before commit");
}

pub fn uninstall_hooks() {
    let hooks_dir = match get_hooks_dir() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("Error: {}", e);
            std::process::exit(1);
        }
    };

    let post_checkout_path = hooks_dir.join("post-checkout");
    let pre_commit_path = hooks_dir.join("pre-commit");

    let mut removed = 0;
    if post_checkout_path.exists() {
        if let Ok(c) = fs::read_to_string(&post_checkout_path) {
            if c.contains("Heald Git Hook") {
                let _ = fs::remove_file(&post_checkout_path);
                removed += 1;
            }
        }
    }

    if pre_commit_path.exists() {
        if let Ok(c) = fs::read_to_string(&pre_commit_path) {
            if c.contains("Heald Git Hook") {
                let _ = fs::remove_file(&pre_commit_path);
                removed += 1;
            }
        }
    }

    println!("✓ Uninstalled {} Heald Git hook(s).", removed);
}

pub fn show_status() {
    let hooks_dir = match get_hooks_dir() {
        Ok(dir) => dir,
        Err(e) => {
            println!("Git hooks: Disabled ({})", e);
            return;
        }
    };

    let post_checkout_path = hooks_dir.join("post-checkout");
    let pre_commit_path = hooks_dir.join("pre-commit");

    let pc_active = post_checkout_path.exists()
        && fs::read_to_string(&post_checkout_path)
            .is_ok_and(|c| c.contains("Heald Git Hook"));
    let pr_active = pre_commit_path.exists()
        && fs::read_to_string(&pre_commit_path)
            .is_ok_and(|c| c.contains("Heald Git Hook"));

    println!("=== Heald Git Hook Status ===");
    println!("• post-checkout hook: {}", if pc_active { "Active (Installed)" } else { "Not installed" });
    println!("• pre-commit hook:    {}", if pr_active { "Active (Installed)" } else { "Not installed" });

    if let Some(branch) = current_git_branch() {
        println!("• Current Git branch: {}", branch);
        let local_base = Path::new(".heald");
        let docs = crate::xref::get_memory_docs(local_base);
        let branch_docs_count = docs
            .iter()
            .filter(|(_, d)| d.frontmatter.branch.as_deref() == Some(&branch))
            .count();
        println!("• Memory docs bound to this branch: {}", branch_docs_count);
    }
}

pub fn handle_on_checkout(_prev_head: Option<&str>, _new_head: Option<&str>, flag: Option<&str>) {
    // Only handle branch checkouts (flag == "1")
    if flag == Some("1") || flag.is_none() {
        if let Some(branch) = current_git_branch() {
            println!("Heald: Switched to branch '{}'. Synchronizing memory routing...", branch);
            crate::cmd::sync::run(None, true);
        }
    }
}

#[cfg(unix)]
fn set_executable(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(metadata) = fs::metadata(p) {
        let mut permissions = metadata.permissions();
        permissions.set_mode(0o755);
        let _ = fs::set_permissions(p, permissions);
    }
}

#[cfg(not(unix))]
fn set_executable(_p: &Path) {}
