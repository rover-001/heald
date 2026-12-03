use chrono::Utc;
use std::io::Read;
use std::path::Path;

/// Returns true if we are inside a Git repo and the working tree has no uncommitted changes.
/// True when the current directory is inside a detectable project workspace.
pub fn is_project_workspace() -> bool {
    let cwd = std::env::current_dir().unwrap_or_default();
    crate::cmd::learn::find_project_root(&cwd).is_some()
}

pub fn is_read_only_session() -> bool {
    if !Path::new(".git").exists() {
        return false;
    }
    match std::process::Command::new("git")
        .args(["status", "--porcelain"])
        .output()
    {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).trim().is_empty(),
        _ => false,
    }
}

pub fn run(summary: Option<&str>, stdin: bool) {
    let local_base = std::env::current_dir().unwrap_or_default().join(".heald");

    let mut body = String::new();
    if let Some(s) = summary {
        body = s.to_string();
    } else if stdin {
        std::io::stdin()
            .read_to_string(&mut body)
            .unwrap_or_default();
    }

    if body.trim().is_empty() {
        eprintln!(
            "ERROR (Heald): You must provide a summary! Example: heald finalize --summary \"What I did...\""
        );
        std::process::exit(1);
    }

    if !is_project_workspace() {
        println!("Not a project workspace; skipping finalize writes.");
        return;
    }

    if is_read_only_session() {
        println!("Read-only / no-change session detected; skipping finalize writes.");
        return;
    }

    // Auto-init if local workspace doesn't exist
    if !local_base.exists() {
        crate::cmd::init::run(false);
    }

    let memory_dir = local_base.join("memory");
    let log_path = memory_dir.join("log.md");

    let timestamp = Utc::now().to_rfc3339();
    let entry = format!("\n## Session {}\n\n{}\n", timestamp, body);

    if log_path.exists() {
        let mut content = std::fs::read_to_string(&log_path).unwrap_or_default();
        content.push_str(&entry);
        std::fs::write(&log_path, content).unwrap();
    } else {
        std::fs::create_dir_all(&memory_dir).unwrap();
        std::fs::write(
            &log_path,
            format!("---\ntype: log\n---\n# Memory Log\n{}", entry),
        )
        .unwrap();
    }

    // 1. Auto-learn: associate modified files from this session with the summary
    crate::cmd::learn::auto_learn_from_git(&body);

    // 2. Auto-clean: if memory docs exceed threshold (20), cluster and consolidate automatically
    crate::cmd::clean::run_clean(true, false, false, Some(20));

    println!("Session log finalized.");
}
