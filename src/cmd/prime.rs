use crate::xref::get_memory_docs;
use std::path::Path;

/// Build a compact (~300-500 token) session-start card without performing any disk writes.
pub fn build_prime_card(root: &Path, local_base: &Path) -> String {
    let project_name = root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("project");

    let mut out = format!("# Heald Prime ({})\n\n", project_name);

    // 1. Detect build / test / lint commands from project manifests
    out.push_str("## Build / Test / Lint\n");
    if root.join("Cargo.toml").exists() {
        out.push_str("- Build: `cargo build --all-targets`\n");
        out.push_str("- Test:  `cargo test`\n");
        out.push_str(
            "- Lint:  `cargo clippy --all-targets -- -D warnings` & `cargo fmt --check`\n",
        );
    } else if root.join("package.json").exists() {
        out.push_str("- Test:  `npm test` (or `pnpm test`)\n");
        out.push_str("- Lint:  `npm run lint`\n");
        out.push_str("- Build: `npm run build`\n");
    } else if root.join("go.mod").exists() {
        out.push_str("- Build: `go build ./...`\n");
        out.push_str("- Test:  `go test ./...`\n");
        out.push_str("- Lint:  `go vet ./...`\n");
    } else if root.join("pyproject.toml").exists() || root.join("requirements.txt").exists() {
        out.push_str("- Test:  `pytest`\n");
        out.push_str("- Lint:  `ruff check .`\n");
    } else {
        out.push_str("- *(No standard build manifest detected in project root)*\n");
    }

    // 2. Extract up to 3 key invariants from active memory (skipping fixtures/off-project)
    let mut invariants: Vec<String> = Vec::new();
    let docs = get_memory_docs(local_base);
    let mut filtered: Vec<_> = docs
        .into_iter()
        .filter(|(_, d)| !d.frontmatter.is_excluded_for_project(Some(project_name)))
        .collect();

    // Pinned first, then newest
    filtered.sort_by_key(|(_, d)| {
        let pinned = d
            .frontmatter
            .tags
            .as_ref()
            .is_some_and(|t| t.iter().any(|x| x.eq_ignore_ascii_case("pinned")));
        if pinned { 0 } else { 1 }
    });

    for (_, doc) in filtered.into_iter().take(3) {
        let title = doc.frontmatter.effective_title();
        let raw_line = doc
            .content
            .lines()
            .map(|l| l.trim())
            .find(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("---"))
            .unwrap_or("");
        let snippet = truncate_at_boundary(raw_line, 140);
        if snippet.is_empty() {
            invariants.push(format!("- **{}**", title));
        } else {
            invariants.push(format!("- **{}**: {}", title, snippet));
        }
    }

    out.push_str("\n## Key Invariants\n");
    if invariants.is_empty() {
        out.push_str("- *(No active project decisions recorded yet)*\n");
    } else {
        for inv in invariants {
            out.push_str(&inv);
            out.push('\n');
        }
    }

    // 3. Minimal workflow guidance
    out.push_str(
        "\n## Workflow\n\
         - **Search memory before editing**: `heald context agents --task \"<goal>\"` (or `heald locate <symbol>` for exact line ranges).\n\
         - **Deep flags**: `--strict-intent` drops unrelated docs; `--compact` condenses output.\n\
         - **Persist**: `heald remember --type decision --title '...' --body '...'` for major choices; `heald finalize --summary '...'` only when files changed.\n",
    );

    out
}

fn truncate_at_boundary(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let slice: String = trimmed.chars().take(max_chars).collect();
    // Prefer sentence boundary ('. ') if it keeps a meaningful prefix
    if let Some(pos) = slice.rfind(". ")
        && pos >= max_chars / 3
    {
        return slice[..=pos].to_string();
    }
    // Fall back to clause/word boundary + ellipsis
    let cut = slice
        .rfind([',', ';', ' '])
        .filter(|&p| p >= max_chars / 3)
        .unwrap_or(slice.len());
    format!("{}...", slice[..cut].trim_end_matches([',', ';', ' ']))
}

pub fn run() {
    let root = std::env::current_dir().unwrap_or_default();
    let local_base = root.join(".heald");
    print!("{}", build_prime_card(&root, &local_base));
}
