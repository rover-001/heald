use crate::bm25::{score_bm25, tokenize};
use crate::okf::Document;
use std::collections::HashMap;
use std::path::Path;

const DEFAULT_BUDGET_TOKENS: usize = 2000;
const DEFAULT_TOP_K: usize = 5;

pub fn assemble_context(
    root: &Path,
    local_base: &Path,
    budget: Option<usize>,
    query: Option<&str>,
    compact: bool,
    strict_intent: bool,
) -> String {
    // Only scaffold if .heald doesn't exist yet; never rewrite index.md on normal reads.
    if !local_base.exists() {
        crate::cmd::init::run(false);
    }

    let memory_dir = local_base.join("memory");
    let index_path = memory_dir.join("index.md");
    if memory_dir.exists() && !index_path.exists() {
        crate::xref::rebuild_memory_index(local_base);
    }

    let project_name = root.file_name().and_then(|n| n.to_str());
    let mut docs = Vec::new();
    let mut index_doc = None;

    if memory_dir.exists() {
        let walker = walkdir::WalkDir::new(&memory_dir)
            .into_iter()
            .filter_map(|e| e.ok());
        for entry in walker {
            let path = entry.path();
            if path.is_file() && path.extension().and_then(|s| s.to_str()) == Some("md") {
                if path.components().any(|c| c.as_os_str() == "archive") {
                    continue;
                }
                if let Ok(doc) = Document::from_file(path) {
                    let fname = path.file_name().and_then(|n| n.to_str());
                    if fname == Some("index.md") {
                        index_doc = Some(doc);
                    } else if fname != Some("log.md")
                        && !doc.frontmatter.is_excluded_for_project(project_name)
                    {
                        docs.push(doc);
                    }
                }
            }
        }
    }

    // Capture total corpus size BEFORE branch/query/budget filtering
    let total_corpus_docs = docs.len();

    // Branch filtering: isolate branch-specific memories from other unmerged branches
    if let Some(active_branch) = crate::cmd::hook::current_git_branch() {
        if active_branch == "main" || active_branch == "master" {
            docs.retain(|d| {
                d.frontmatter
                    .branch
                    .as_deref()
                    .is_none_or(|b| b == "main" || b == "master")
            });
        } else {
            docs.retain(|d| {
                d.frontmatter
                    .branch
                    .as_deref()
                    .is_none_or(|b| b == "main" || b == "master" || b == active_branch)
            });
        }
    }

    if let Some(q) = query {
        let q_tokens = tokenize(q);
        if !q_tokens.is_empty() {
            let doc_tokens_list: Vec<Vec<String>> = docs
                .iter()
                .map(|d| {
                    let mut text = String::new();
                    if let Some(title) = &d.frontmatter.title {
                        text.push_str(title);
                        text.push(' ');
                    }
                    if let Some(tags) = &d.frontmatter.tags {
                        text.push_str(&tags.join(" "));
                        text.push(' ');
                    }
                    text.push_str(&d.content);
                    tokenize(&text)
                })
                .collect();

            let total_docs = docs.len();
            let total_len: usize = doc_tokens_list.iter().map(|dt| dt.len()).sum();
            let avg_doc_len = if total_docs > 0 {
                total_len as f64 / total_docs as f64
            } else {
                1.0
            };

            let mut doc_freqs: HashMap<String, usize> = HashMap::new();
            for dt in &doc_tokens_list {
                let mut unique = std::collections::HashSet::new();
                for t in dt {
                    if unique.insert(t.clone()) {
                        *doc_freqs.entry(t.clone()).or_insert(0) += 1;
                    }
                }
            }

            let mut scored_docs: Vec<(f64, i32, Document)> = docs
                .into_iter()
                .enumerate()
                .map(|(i, d)| {
                    let bm25 = score_bm25(
                        &q_tokens,
                        &doc_tokens_list[i],
                        doc_tokens_list[i].len(),
                        avg_doc_len,
                        &doc_freqs,
                        total_docs,
                    );
                    let base_s = score(&d);
                    (bm25, base_s, d)
                })
                .collect();

            scored_docs.sort_by(|a, b| {
                let a_has_match = a.0 > 0.0001;
                let b_has_match = b.0 > 0.0001;
                match (b_has_match, a_has_match) {
                    (true, false) => std::cmp::Ordering::Greater,
                    (false, true) => std::cmp::Ordering::Less,
                    (true, true) => {
                        b.0.partial_cmp(&a.0)
                            .unwrap_or(std::cmp::Ordering::Equal)
                            .then_with(|| b.1.cmp(&a.1))
                    }
                    (false, false) => b.1.cmp(&a.1),
                }
            });

            if strict_intent {
                // Never fall back to all docs when strict_intent is active.
                docs = scored_docs
                    .into_iter()
                    .filter(|(bm, _, _)| *bm > 0.0001)
                    .map(|(_, _, d)| d)
                    .collect();
            } else {
                docs = scored_docs
                    .into_iter()
                    .take(DEFAULT_TOP_K)
                    .map(|(_, _, d)| d)
                    .collect();
            }
        } else if strict_intent {
            docs.clear();
        } else {
            docs.sort_by_key(|d| -score(d));
            if budget.is_none() {
                docs.truncate(DEFAULT_TOP_K);
            }
        }
    } else {
        docs.sort_by_key(|d| -score(d));
        if budget.is_none() {
            docs.truncate(DEFAULT_TOP_K);
        }
    }

    let budget_chars = budget.unwrap_or(DEFAULT_BUDGET_TOKENS) * 4;
    let intent_tag = if strict_intent {
        " [Intent-Sliced]"
    } else {
        ""
    };

    // Reserve header size against budget
    let header_placeholder = format!(
        "<!-- Heald Context: Included {}/{} memory documents (Budget: {} chars{}{}) -->",
        docs.len(),
        total_corpus_docs,
        budget_chars,
        query
            .map(|q| format!(", Query: \"{}\"", q))
            .unwrap_or_default(),
        intent_tag
    );

    let mut current_chars = header_placeholder.len();
    let mut rendered_sections: Vec<String> = Vec::new();
    let mut included_doc_count = 0usize;

    // Optional index.md: only in non-compact, non-query mode when it fits in budget
    if !compact
        && query.is_none()
        && let Some(idx) = index_doc
    {
        let rendered = render_full_doc(&idx);
        if current_chars + rendered.len() + 2 <= budget_chars {
            current_chars += rendered.len() + 2;
            rendered_sections.push(rendered);
        }
    }

    for doc in &docs {
        let rendered = if compact {
            format_compact_doc(doc)
        } else {
            render_full_doc(doc)
        };
        if current_chars + rendered.len() + 2 <= budget_chars {
            current_chars += rendered.len() + 2;
            rendered_sections.push(rendered);
            included_doc_count += 1;
        }
    }

    // Optional Learned Code Navigation Guide, strictly accounted against remaining budget
    if current_chars + 80 <= budget_chars
        && local_base.join("knowledge").join("features.json").exists()
    {
        let kb = crate::cmd::learn::load_or_refresh_knowledge(root, local_base);
        let nav_section = build_budgeted_nav_section(&kb, query, budget_chars - current_chars);
        if !nav_section.is_empty() {
            current_chars += nav_section.len() + 2;
            rendered_sections.push(nav_section);
        }
    }

    // Compact drift warning if budget allows
    if current_chars + 90 <= budget_chars
        && local_base.join("knowledge").join("features.json").exists()
    {
        let drift_items = crate::cmd::drift::detect_drift(local_base, root);
        if !drift_items.is_empty() {
            let warn = format!(
                "<!-- Heald Drift: {} stale reference(s) detected; run `heald drift` to inspect. -->",
                drift_items.len()
            );
            if current_chars + warn.len() + 2 <= budget_chars {
                rendered_sections.push(warn);
            }
        }
    }

    let header = format!(
        "<!-- Heald Context: Included {}/{} memory documents (Budget: {} chars{}{}) -->",
        included_doc_count,
        total_corpus_docs,
        budget_chars,
        query
            .map(|q| format!(", Query: \"{}\"", q))
            .unwrap_or_default(),
        intent_tag
    );

    let mut out = header;
    for sec in rendered_sections {
        out.push_str("\n\n");
        out.push_str(&sec);
    }
    out.push('\n');
    out
}

fn render_full_doc(doc: &Document) -> String {
    let title_to_show = doc
        .frontmatter
        .title
        .as_deref()
        .unwrap_or(&doc.frontmatter.r#type);
    let trimmed = doc.content.trim();
    if trimmed.starts_with(&format!("# {}", title_to_show)) || trimmed.starts_with("# ") {
        trimmed.to_string()
    } else {
        format!("# {}\n\n{}", title_to_show, trimmed)
    }
}

fn build_budgeted_nav_section(
    kb: &crate::cmd::learn::KnowledgeBase,
    query: Option<&str>,
    max_chars: usize,
) -> String {
    let header = "# Learned Code Navigation & Feature Index\n";
    if max_chars < header.len() + 20 {
        return String::new();
    }

    let mut out = String::from(header);
    if let Some(q) = query {
        let matches = crate::cmd::learn::query_knowledge(kb, q);
        if !matches.is_empty() {
            for (feat, matched_files, _) in matches.into_iter().take(4) {
                let feat_line = format!("\n### Feature: {}\n", feat.name);
                if out.len() + feat_line.len() > max_chars {
                    break;
                }
                out.push_str(&feat_line);
                for (file, syms) in matched_files.into_iter().take(6) {
                    let file_line = format!("- `{}` ({})\n", file.path, file.layer);
                    if out.len() + file_line.len() > max_chars {
                        break;
                    }
                    out.push_str(&file_line);
                    let top_syms = if !syms.is_empty() {
                        syms
                    } else {
                        file.symbols.iter().collect()
                    };
                    for sym in top_syms.into_iter().take(6) {
                        let range = if let Some(end) = sym.end_line {
                            format!("L{}-L{}", sym.line, end)
                        } else {
                            format!("L{}", sym.line)
                        };
                        let sym_line = format!("  * `{}` [{}] ({})\n", sym.name, sym.kind, range);
                        if out.len() + sym_line.len() > max_chars {
                            break;
                        }
                        out.push_str(&sym_line);
                    }
                }
            }
        } else {
            for feat in kb.features.iter().take(5) {
                let files: Vec<String> =
                    feat.files.iter().take(2).map(|f| f.path.clone()).collect();
                let line = format!("- **{}**: {}\n", feat.name, files.join(", "));
                if out.len() + line.len() > max_chars {
                    break;
                }
                out.push_str(&line);
            }
        }
    } else {
        for feat in kb.features.iter().take(6) {
            let files: Vec<String> = feat.files.iter().take(3).map(|f| f.path.clone()).collect();
            let line = format!("- **{}**: {}\n", feat.name, files.join(", "));
            if out.len() + line.len() > max_chars {
                break;
            }
            out.push_str(&line);
        }
    }

    if out.len() <= header.len() {
        String::new()
    } else {
        out.trim_end().to_string()
    }
}

pub fn run(
    _harness: &str,
    budget: Option<usize>,
    query: Option<&str>,
    compact: bool,
    strict_intent: bool,
) {
    let root = std::env::current_dir().unwrap_or_default();
    let local_base = root.join(".heald");
    let out = assemble_context(&root, &local_base, budget, query, compact, strict_intent);
    print!("{}", out);
}

pub fn slice_manifest_index(idx: &Document, included_titles: &[String]) -> Document {
    let mut sliced_lines = Vec::new();
    let mut in_table = false;

    for line in idx.content.lines() {
        if line.starts_with("| Title |") || line.starts_with("| :---") {
            in_table = true;
            sliced_lines.push(line);
            continue;
        }

        if in_table && line.starts_with('|') {
            let lower_line = line.to_lowercase();
            let matches = included_titles
                .iter()
                .any(|t| lower_line.contains(&t.to_lowercase()));
            if matches {
                sliced_lines.push(line);
            }
        } else {
            if in_table && !line.starts_with('|') {
                in_table = false;
            }
            sliced_lines.push(line);
        }
    }

    let mut new_doc = idx.clone();
    new_doc.content = sliced_lines.join("\n");
    new_doc
}

pub fn format_compact_doc(doc: &Document) -> String {
    let title = doc.frontmatter.effective_title();
    let date_str = doc
        .frontmatter
        .timestamp
        .as_deref()
        .map(|t| {
            if t.len() >= 10 {
                format!(" ({})", &t[..10])
            } else {
                format!(" ({})", t)
            }
        })
        .unwrap_or_default();

    let mut bullets = Vec::new();
    for line in doc.content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("---") {
            continue;
        }
        if trimmed.starts_with("- ") || trimmed.starts_with("* ") {
            bullets.push(trimmed.to_string());
        } else if bullets.is_empty() {
            bullets.push(format!("- {}", trimmed));
        }
        if bullets.len() >= 4 {
            break;
        }
    }
    if bullets.is_empty() {
        bullets.push(format!(
            "- {}",
            doc.content.trim().chars().take(120).collect::<String>()
        ));
    }
    format!("### {}{}\n{}", title, date_str, bullets.join("\n"))
}

fn score(doc: &Document) -> i32 {
    let mut s = 0;
    if let Some(tags) = &doc.frontmatter.tags
        && tags.iter().any(|t| t == "pinned")
    {
        s += 1000;
    }
    if let Some(ts) = &doc.frontmatter.timestamp
        && let Ok(dt) = chrono::DateTime::parse_from_rfc3339(ts)
    {
        let days = (chrono::Utc::now() - dt.with_timezone(&chrono::Utc)).num_days();
        s += (100 - days).max(0) as i32;
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_score_pinned() {
        let doc_pinned = Document {
            frontmatter: crate::okf::Frontmatter {
                r#type: "decision".to_string(),
                tags: Some(vec!["pinned".to_string()]),
                ..Default::default()
            },
            content: "test".to_string(),
        };
        let doc_unpinned = Document {
            frontmatter: crate::okf::Frontmatter {
                r#type: "decision".to_string(),
                ..Default::default()
            },
            content: "test".to_string(),
        };
        assert!(score(&doc_pinned) > score(&doc_unpinned) + 500);
    }
}
