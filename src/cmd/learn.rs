use crate::bm25::tokenize;
use crate::xref::normalize_path;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymbolInfo {
    pub name: String,
    pub kind: String, // "Function", "Hook", "Component", "Query", "Mutation", "Route", "Struct", "Class"
    pub line: usize,
    #[serde(default)]
    pub end_line: Option<usize>,
    #[serde(default)]
    pub signature: Option<String>,
    pub doc: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LearnedFile {
    pub path: String,
    pub layer: String, // "Route", "Hook", "Component", "Store", "Database", "Service", "Util"
    pub symbols: Vec<SymbolInfo>,
    #[serde(default)]
    pub hash: Option<String>,
    #[serde(default)]
    pub mtime_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LearnedFeature {
    pub name: String,
    pub description: String,
    pub files: Vec<LearnedFile>,
    pub workflows: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct KnowledgeBase {
    pub last_scanned: String,
    pub features: Vec<LearnedFeature>,
    pub file_index: HashMap<String, String>, // file_path -> feature_name
    pub workflows: Vec<WorkflowGuide>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowGuide {
    pub feature: String,
    pub files: Vec<String>,
    pub symbols: Vec<String>,
    pub guidance: String,
    pub updated_at: String,
}

fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{:016x}", hash)
}

fn file_mtime_secs(path: &Path) -> Option<u64> {
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
}

/// Classify the architectural layer of a file based on path and name
pub fn classify_layer(rel_path: &str) -> &'static str {
    let lower = rel_path.to_lowercase();
    let name = Path::new(rel_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_lowercase();

    if lower.contains("routes/")
        || lower.contains("screens/")
        || lower.contains("pages/")
        || lower.contains("app/")
    {
        "Route"
    } else if lower.contains("stores/")
        || lower.contains("context/")
        || lower.contains("state/")
        || lower.contains("redux")
    {
        "Store"
    } else if lower.contains("db/")
        || lower.contains("queries/")
        || lower.contains("schema")
        || lower.contains("migrations/")
    {
        "Database"
    } else if lower.contains("services/") || lower.contains("api/") || lower.contains("server/") {
        "Service"
    } else if lower.contains("hooks/") || name.starts_with("use") {
        "Hook"
    } else if lower.contains("components/")
        || (rel_path.ends_with(".tsx") && name.chars().next().is_some_and(|c| c.is_uppercase()))
    {
        "Component"
    } else {
        "Util"
    }
}

/// Detect repo-derived feature/subsystem domain for a file from its path.
pub fn detect_file_feature(rel_path: &str, _content: &str) -> String {
    let lower_path = rel_path.to_lowercase();

    if lower_path.contains("clean") || lower_path.contains("compact") {
        "Memory Consolidation & Clean".to_string()
    } else if lower_path.contains("learn") || lower_path.contains("drift") {
        "Codebase Learning & Indexing".to_string()
    } else if lower_path.contains("mcp") || lower_path.contains("serve") {
        "Model Context Protocol (MCP)".to_string()
    } else if lower_path.contains("context")
        || lower_path.contains("remember")
        || lower_path.contains("finalize")
        || lower_path.contains("prime")
    {
        "Context & Memory Engine".to_string()
    } else if lower_path.contains("bm25")
        || lower_path.contains("search")
        || lower_path.contains("tokenize")
    {
        "Search & Retrieval".to_string()
    } else if lower_path.starts_with("src/cmd/") || lower_path.contains("/cmd/") {
        "CLI Commands".to_string()
    } else if lower_path.starts_with("tests/") || lower_path.contains("/tests/") {
        "Integration Tests".to_string()
    } else {
        // Derive category from top-level directory or src/<subdir>
        let parts: Vec<&str> = rel_path.split('/').filter(|p| !p.is_empty()).collect();
        if parts.len() >= 3 && parts[0] == "src" {
            format!("Module: {}", capitalize(parts[1]))
        } else if parts.len() >= 2 && parts[0] != "src" {
            format!("Module: {}", capitalize(parts[0]))
        } else {
            "Core Application Logic".to_string()
        }
    }
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(f) => f.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

fn extract_preceding_doc(lines: &[&str], idx: usize) -> Option<String> {
    let mut doc_lines = Vec::new();
    let mut i = idx;
    while i > 0 {
        i -= 1;
        let t = lines[i].trim();
        if let Some(rest) = t.strip_prefix("///") {
            doc_lines.push(rest.trim().to_string());
        } else if let Some(rest) = t.strip_prefix("//!") {
            doc_lines.push(rest.trim().to_string());
        } else if t.starts_with('#') && !t.starts_with("#[") && !t.starts_with("#!") {
            doc_lines.push(t.trim_start_matches('#').trim().to_string());
        } else if t.starts_with('*') && !t.starts_with("*/") {
            doc_lines.push(t.trim_start_matches('*').trim().to_string());
        } else if t.starts_with("/**") || t.starts_with("*/") {
            if t.starts_with("/**") {
                let cleaned = t.trim_start_matches("/**").trim_end_matches("*/").trim();
                if !cleaned.is_empty() {
                    doc_lines.push(cleaned.to_string());
                }
                break;
            }
        } else if t.starts_with("#[") || t.starts_with('@') {
            // Attributes / decorators between doc comment and declaration
            continue;
        } else {
            break;
        }
        if doc_lines.len() >= 3 {
            break;
        }
    }
    if doc_lines.is_empty() {
        None
    } else {
        doc_lines.reverse();
        let joined = doc_lines.join(" ");
        let truncated: String = joined.chars().take(160).collect();
        Some(truncated)
    }
}

fn extract_signature(line_trimmed: &str) -> String {
    let sig = line_trimmed
        .split('{')
        .next()
        .unwrap_or(line_trimmed)
        .trim()
        .trim_end_matches(':')
        .trim();
    sig.chars().take(120).collect()
}

fn find_brace_end_line(lines: &[&str], start_idx: usize) -> usize {
    let mut depth: i32 = 0;
    let mut seen_open = false;

    for (offset, line) in lines[start_idx..].iter().enumerate() {
        for ch in line.chars() {
            if ch == '{' {
                depth += 1;
                seen_open = true;
            } else if ch == '}' {
                depth -= 1;
                if seen_open && depth <= 0 {
                    return start_idx + offset + 1;
                }
            }
        }
        // Single-line statement without braces (e.g., arrow fn or semicolon)
        if !seen_open && (line.trim().ends_with(';') || (offset > 0 && line.trim().is_empty())) {
            return start_idx + offset + 1;
        }
    }
    start_idx + 1
}

fn find_python_end_line(lines: &[&str], start_idx: usize) -> usize {
    let base_indent = lines[start_idx]
        .chars()
        .take_while(|c| c.is_whitespace())
        .count();
    let mut last_non_empty = start_idx + 1;
    for (offset, line) in lines[start_idx + 1..].iter().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let indent = line.chars().take_while(|c| c.is_whitespace()).count();
        if indent <= base_indent {
            break;
        }
        last_non_empty = start_idx + 1 + offset + 1;
    }
    last_non_empty
}

/// Extract symbols (functions, hooks, components, queries, types) with end_line, signature, and doc.
pub fn extract_symbols(content: &str, file_ext: &str) -> Vec<SymbolInfo> {
    let mut symbols = Vec::new();

    let re_ts_fn = regex::Regex::new(r"export\s+(?:async\s+)?function\s+([a-zA-Z0-9_]+)").unwrap();
    let re_ts_const_fn =
        regex::Regex::new(r"export\s+const\s+([a-zA-Z0-9_]+)\s*=\s*(?:async\s*)?\(").unwrap();
    let re_ts_convex = regex::Regex::new(r"export\s+const\s+([a-zA-Z0-9_]+)\s*=\s*(?:internalM|m|q|internalQ|a|internalA)(?:utation|uery|ction)\(").unwrap();
    let re_ts_component =
        regex::Regex::new(r"export\s+(?:default\s+)?function\s+([A-Z][a-zA-Z0-9_]+)").unwrap();
    let re_regular_fn =
        regex::Regex::new(r"^(?:async\s+)?function\s+([a-zA-Z0-9_]+)\s*\(").unwrap();

    let re_rust_fn =
        regex::Regex::new(r"(?:pub(?:\([^\)]+\))?\s+)?(?:async\s+)?fn\s+([a-zA-Z0-9_]+)").unwrap();
    let re_rust_struct =
        regex::Regex::new(r"(?:pub(?:\([^\)]+\))?\s+)?(?:struct|enum|trait)\s+([a-zA-Z0-9_]+)")
            .unwrap();

    let re_py_fn = regex::Regex::new(r"^\s*(?:async\s+)?def\s+([a-zA-Z0-9_]+)\s*\(").unwrap();
    let re_py_class = regex::Regex::new(r"^\s*class\s+([a-zA-Z0-9_]+)").unwrap();

    let re_go_fn = regex::Regex::new(r"^func\s+(?:\([^\)]+\)\s+)?([a-zA-Z0-9_]+)\s*\(").unwrap();

    let lines: Vec<&str> = content.lines().collect();

    for (idx, line) in lines.iter().enumerate() {
        let line_num = idx + 1;
        let line_trimmed = line.trim();

        let mut push_brace_sym = |name: String, kind: &str| {
            let end = find_brace_end_line(&lines, idx);
            symbols.push(SymbolInfo {
                name,
                kind: kind.to_string(),
                line: line_num,
                end_line: Some(end),
                signature: Some(extract_signature(line_trimmed)),
                doc: extract_preceding_doc(&lines, idx),
            });
        };

        if matches!(file_ext, "ts" | "tsx" | "js" | "jsx") {
            if let Some(cap) = re_ts_convex.captures(line_trimmed) {
                let kind = if line_trimmed.contains("mutation") {
                    "Mutation"
                } else if line_trimmed.contains("query") {
                    "Query"
                } else {
                    "Action"
                };
                push_brace_sym(cap[1].to_string(), kind);
            } else if let Some(cap) = re_ts_fn.captures(line_trimmed) {
                let name = cap[1].to_string();
                let kind = if name.starts_with("use") {
                    "Hook"
                } else if name.chars().next().is_some_and(|c| c.is_uppercase()) {
                    "Component"
                } else {
                    "Function"
                };
                push_brace_sym(name, kind);
            } else if let Some(cap) = re_ts_const_fn.captures(line_trimmed) {
                let name = cap[1].to_string();
                let kind = if name.starts_with("use") {
                    "Hook"
                } else if name.chars().next().is_some_and(|c| c.is_uppercase()) {
                    "Component"
                } else {
                    "Function"
                };
                push_brace_sym(name, kind);
            } else if let Some(cap) = re_ts_component.captures(line_trimmed) {
                push_brace_sym(cap[1].to_string(), "Component");
            } else if let Some(cap) = re_regular_fn.captures(line_trimmed) {
                let name = cap[1].to_string();
                if name.starts_with("use") {
                    push_brace_sym(name, "Hook");
                }
            }
        } else if file_ext == "rs" {
            if let Some(cap) = re_rust_fn.captures(line_trimmed) {
                push_brace_sym(cap[1].to_string(), "Function");
            } else if let Some(cap) = re_rust_struct.captures(line_trimmed) {
                push_brace_sym(cap[1].to_string(), "Type");
            }
        } else if file_ext == "py" {
            if let Some(cap) = re_py_fn.captures(line) {
                let end = find_python_end_line(&lines, idx);
                symbols.push(SymbolInfo {
                    name: cap[1].to_string(),
                    kind: "Function".to_string(),
                    line: line_num,
                    end_line: Some(end),
                    signature: Some(extract_signature(line_trimmed)),
                    doc: extract_preceding_doc(&lines, idx),
                });
            } else if let Some(cap) = re_py_class.captures(line) {
                let end = find_python_end_line(&lines, idx);
                symbols.push(SymbolInfo {
                    name: cap[1].to_string(),
                    kind: "Class".to_string(),
                    line: line_num,
                    end_line: Some(end),
                    signature: Some(extract_signature(line_trimmed)),
                    doc: extract_preceding_doc(&lines, idx),
                });
            }
        } else if file_ext == "go"
            && let Some(cap) = re_go_fn.captures(line)
        {
            push_brace_sym(cap[1].to_string(), "Function");
        }
    }

    symbols
}

/// Scan project codebase and build knowledge base
pub fn scan_codebase(root: &Path) -> KnowledgeBase {
    let mut feature_groups: HashMap<String, Vec<LearnedFile>> = HashMap::new();
    let mut file_index = HashMap::new();

    let walker = ignore::WalkBuilder::new(root).hidden(false).build();

    for entry in walker.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }

        let path_str = path.to_string_lossy();
        if path_str.contains("/.git/")
            || path_str.contains("/.heald/")
            || path_str.contains("/node_modules/")
            || path_str.contains("/target/")
            || path_str.contains("/dist/")
            || path_str.contains("/.output/")
            || path_str.contains("/.next/")
            || path_str.contains("/android/")
            || path_str.contains("/ios/")
            || path_str.contains("/.convex/")
            || path_str.contains("/assets/")
        {
            continue;
        }

        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if !matches!(ext, "ts" | "tsx" | "js" | "jsx" | "rs" | "py" | "go") {
            continue;
        }

        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if file_name.ends_with(".min.js")
            || file_name.ends_with(".bundle.js")
            || file_name.ends_with(".gen.ts")
        {
            continue;
        }

        let rel = path.strip_prefix(root).unwrap_or(path);
        let rel_str = normalize_path(&rel.to_string_lossy());

        if let Ok(content) = fs::read_to_string(path) {
            let layer = classify_layer(&rel_str).to_string();
            let symbols = extract_symbols(&content, ext);

            if !symbols.is_empty() || layer == "Route" || layer == "Store" || layer == "Database" {
                let feature_name = detect_file_feature(&rel_str, &content);
                let learned_file = LearnedFile {
                    path: rel_str.clone(),
                    layer,
                    symbols,
                    hash: Some(fnv1a_hex(content.as_bytes())),
                    mtime_secs: file_mtime_secs(path),
                };
                file_index.insert(rel_str.clone(), feature_name.clone());
                feature_groups
                    .entry(feature_name)
                    .or_default()
                    .push(learned_file);
            }
        }
    }

    let mut features = Vec::new();
    for (name, mut files) in feature_groups {
        files.sort_by(|a, b| a.path.cmp(&b.path));
        features.push(LearnedFeature {
            name: name.clone(),
            description: format!("Architectural subsystem covering {}", name),
            files,
            workflows: Vec::new(),
        });
    }
    features.sort_by(|a, b| a.name.cmp(&b.name));

    KnowledgeBase {
        last_scanned: chrono::Utc::now().to_rfc3339(),
        features,
        file_index,
        workflows: Vec::new(),
    }
}

/// Save knowledge base to .heald/knowledge/
pub fn save_knowledge(local_base: &Path, kb: &KnowledgeBase) {
    let knowledge_dir = local_base.join("knowledge");
    let _ = fs::create_dir_all(&knowledge_dir);

    let json_path = knowledge_dir.join("features.json");
    if let Ok(serialized) = serde_json::to_string_pretty(kb) {
        let _ = fs::write(&json_path, serialized);
    }

    let md_path = knowledge_dir.join("feature-map.md");
    let md_content = generate_markdown_feature_map(kb);
    let _ = fs::write(&md_path, md_content);
}

fn dedup_workflows(wfs: Vec<WorkflowGuide>) -> Vec<WorkflowGuide> {
    let mut seen: HashSet<(String, Vec<String>, String)> = HashSet::new();
    let mut deduped = Vec::new();
    for wf in wfs {
        let key = (wf.feature.clone(), wf.files.clone(), wf.guidance.clone());
        if seen.insert(key) {
            deduped.push(wf);
        }
    }
    deduped
}

/// Load knowledge base from .heald/knowledge/features.json
pub fn load_knowledge(local_base: &Path) -> Option<KnowledgeBase> {
    let json_path = local_base.join("knowledge").join("features.json");
    if json_path.exists()
        && let Ok(raw) = fs::read_to_string(json_path)
        && let Ok(mut kb) = serde_json::from_str::<KnowledgeBase>(&raw)
    {
        let wf_path = local_base.join("knowledge").join("workflows.json");
        if wf_path.exists()
            && let Ok(wf_raw) = fs::read_to_string(wf_path)
            && let Ok(wfs) = serde_json::from_str::<Vec<WorkflowGuide>>(&wf_raw)
        {
            kb.workflows = dedup_workflows(wfs);
        }
        return Some(kb);
    }
    None
}

/// Load knowledge base and automatically refresh if any indexed file is stale or missing.
pub fn load_or_refresh_knowledge(root: &Path, local_base: &Path) -> KnowledgeBase {
    if let Some(kb) = load_knowledge(local_base) {
        let mut stale = false;
        'outer: for feat in &kb.features {
            for file in &feat.files {
                let full = root.join(&file.path);
                if !full.exists() {
                    stale = true;
                    break 'outer;
                }
                let cur_mtime = file_mtime_secs(&full);
                if cur_mtime != file.mtime_secs || file.hash.is_none() {
                    stale = true;
                    break 'outer;
                }
                if let Ok(bytes) = fs::read(&full) {
                    let cur_hash = fnv1a_hex(&bytes);
                    if file.hash.as_deref() != Some(&cur_hash) {
                        stale = true;
                        break 'outer;
                    }
                } else {
                    stale = true;
                    break 'outer;
                }
            }
        }
        if !stale {
            return kb;
        }
    }

    let mut fresh = scan_codebase(root);
    // Preserve deduplicated workflows
    let wf_path = local_base.join("knowledge").join("workflows.json");
    if wf_path.exists()
        && let Ok(wf_raw) = fs::read_to_string(&wf_path)
        && let Ok(wfs) = serde_json::from_str::<Vec<WorkflowGuide>>(&wf_raw)
    {
        fresh.workflows = dedup_workflows(wfs);
    }
    if local_base.exists() {
        save_knowledge(local_base, &fresh);
    }
    fresh
}

/// Locate exact file & start-end line ranges for a symbol, signature, or file query.
pub fn locate_symbol(root: &Path, local_base: &Path, query: &str) -> String {
    let kb = load_or_refresh_knowledge(root, local_base);
    let q_lower = query.trim().to_lowercase();
    let q_tokens = tokenize(query);

    #[derive(Clone)]
    struct Hit {
        score: i32,
        path: String,
        layer: String,
        sym: SymbolInfo,
    }

    let mut hits: Vec<Hit> = Vec::new();
    for feat in &kb.features {
        for file in &feat.files {
            let path_lower = file.path.to_lowercase();
            for sym in &file.symbols {
                let name_lower = sym.name.to_lowercase();
                let sig_lower = sym.signature.as_deref().unwrap_or("").to_lowercase();
                let mut score = 0;
                if name_lower == q_lower {
                    score += 100;
                } else if name_lower.starts_with(&q_lower) {
                    score += 60;
                } else if name_lower.contains(&q_lower) {
                    score += 40;
                }
                for t in &q_tokens {
                    if name_lower.contains(t) {
                        score += 15;
                    }
                    if path_lower.contains(t) {
                        score += 8;
                    }
                    if sig_lower.contains(t) {
                        score += 5;
                    }
                }
                if score > 0 {
                    hits.push(Hit {
                        score,
                        path: file.path.clone(),
                        layer: file.layer.clone(),
                        sym: sym.clone(),
                    });
                }
            }
        }
    }

    hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.path.cmp(&b.path)));

    if hits.is_empty() {
        return format!("No symbols found matching '{}'.", query);
    }

    let mut out = format!(
        "=== Heald Locate: '{}' ({} matches) ===\n",
        query,
        hits.len()
    );
    for hit in hits.into_iter().take(15) {
        let range = if let Some(end) = hit.sym.end_line {
            format!("L{}-L{}", hit.sym.line, end)
        } else {
            format!("L{}", hit.sym.line)
        };
        out.push_str(&format!(
            "- `{}:{}` — `{}` [{}] ({})\n",
            hit.path, range, hit.sym.name, hit.sym.kind, hit.layer
        ));
        if let Some(sig) = &hit.sym.signature {
            out.push_str(&format!("  sig: `{}`\n", sig));
        }
        if let Some(doc) = &hit.sym.doc {
            out.push_str(&format!("  doc: {}\n", doc));
        }
    }
    out
}

/// Generate human/agent-readable markdown feature map
pub fn generate_markdown_feature_map(kb: &KnowledgeBase) -> String {
    let mut out = String::new();
    out.push_str("# Heald Learned Codebase & Feature Navigator\n\n");
    out.push_str(
        "Generated by `heald learn`. Fast index of features, primary files, and functions.\n\n",
    );

    for feat in &kb.features {
        out.push_str(&format!("## Feature: {}\n\n", feat.name));
        for file in &feat.files {
            out.push_str(&format!("### `{}` ({})\n", file.path, file.layer));
            if file.symbols.is_empty() {
                out.push_str("  *(Primary file for this feature)*\n");
            } else {
                for sym in &file.symbols {
                    let range = if let Some(end) = sym.end_line {
                        format!("L{}-L{}", sym.line, end)
                    } else {
                        format!("L{}", sym.line)
                    };
                    out.push_str(&format!("  - `{}` [{}] ({})\n", sym.name, sym.kind, range));
                }
            }
            out.push('\n');
        }

        if !feat.workflows.is_empty() {
            out.push_str("#### Learned Workflows & Guidelines:\n");
            for wf in &feat.workflows {
                out.push_str(&format!("- {}\n", wf));
            }
            out.push('\n');
        }
    }

    if !kb.workflows.is_empty() {
        out.push_str("## Active Task & Flow Guides\n\n");
        for wf in &kb.workflows {
            out.push_str(&format!("### {}\n", wf.feature));
            out.push_str(&format!("- **Files**: {}\n", wf.files.join(", ")));
            if !wf.symbols.is_empty() {
                out.push_str(&format!("- **Functions**: {}\n", wf.symbols.join(", ")));
            }
            out.push_str(&format!("- **Guidance**: {}\n\n", wf.guidance));
        }
    }

    out
}

pub type QueryMatchResult<'a> = (
    &'a LearnedFeature,
    Vec<(&'a LearnedFile, Vec<&'a SymbolInfo>)>,
    f64,
);

/// Search knowledge base for relevant feature, files, and functions
pub fn query_knowledge<'a>(kb: &'a KnowledgeBase, query: &str) -> Vec<QueryMatchResult<'a>> {
    let q_tokens = tokenize(query);
    let mut scored_results = Vec::new();

    for feat in &kb.features {
        let mut score: f64 = 0.0;
        let feat_name_lower = feat.name.to_lowercase();
        for t in &q_tokens {
            if feat_name_lower.contains(t) {
                score += 5.0;
            }
        }

        let mut matched_files: Vec<(&'a LearnedFile, Vec<&'a SymbolInfo>, f64)> = Vec::new();

        for file in &feat.files {
            let mut file_score: f64 = 0.0;
            let path_lower = file.path.to_lowercase();
            for t in &q_tokens {
                if path_lower.contains(t) {
                    file_score += 3.0;
                }
            }

            let mut matched_symbols = Vec::new();
            for sym in &file.symbols {
                let sym_lower = sym.name.to_lowercase();
                let mut sym_matched = false;
                for t in &q_tokens {
                    if sym_lower.contains(t) {
                        file_score += 2.0;
                        sym_matched = true;
                    }
                }
                if sym_matched {
                    matched_symbols.push(sym);
                }
            }

            if file_score > 0.0 || score > 0.0 {
                matched_files.push((file, matched_symbols, file_score));
                score += file_score;
            }
        }

        matched_files.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
        let ordered_files = matched_files.into_iter().map(|(f, s, _)| (f, s)).collect();

        for wf in &kb.workflows {
            if wf.feature == feat.name {
                for t in &q_tokens {
                    if wf.guidance.to_lowercase().contains(t) {
                        score += 3.0;
                    }
                }
            }
        }

        if score > 0.0 {
            scored_results.push((feat, ordered_files, score));
        }
    }

    scored_results.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
    scored_results
}

/// Auto-learn: detect modified files from working-tree git status and record workflow guidance.
pub fn auto_learn_from_git(summary: &str) {
    let root = std::env::current_dir().unwrap_or_default();
    let local_base = root.join(".heald");
    if !local_base.exists() {
        return;
    }

    // Refresh stale knowledge entries on touched codebase
    let _ = load_or_refresh_knowledge(&root, &local_base);

    let git_out = std::process::Command::new("git")
        .args(["status", "--porcelain"])
        .output();

    let touched_files: Vec<String> = match git_out {
        Ok(out) if out.status.success() => {
            let s = String::from_utf8_lossy(&out.stdout);
            s.lines()
                .map(|l| {
                    l.trim_start_matches(|c: char| {
                        c.is_whitespace() || c == 'M' || c == 'A' || c == '?'
                    })
                    .trim()
                    .to_string()
                })
                .filter(|f| {
                    !f.is_empty()
                        && (f.ends_with(".ts")
                            || f.ends_with(".tsx")
                            || f.ends_with(".rs")
                            || f.ends_with(".py")
                            || f.ends_with(".go"))
                })
                .collect()
        }
        _ => Vec::new(),
    };

    if touched_files.is_empty() {
        return;
    }

    record_learning_workflow(&local_base, None, &touched_files, None, summary);
}

/// Record a learning workflow entry (deduplicated by feature + files + guidance).
pub fn record_learning_workflow(
    local_base: &Path,
    feature_opt: Option<&str>,
    files: &[String],
    symbols_opt: Option<&[String]>,
    guidance: &str,
) {
    let knowledge_dir = local_base.join("knowledge");
    let _ = fs::create_dir_all(&knowledge_dir);
    let wf_path = knowledge_dir.join("workflows.json");

    let workflows: Vec<WorkflowGuide> = if wf_path.exists() {
        fs::read_to_string(&wf_path)
            .ok()
            .and_then(|r| serde_json::from_str(&r).ok())
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let mut workflows = dedup_workflows(workflows);

    let feature_name = feature_opt.map(|s| s.to_string()).unwrap_or_else(|| {
        if let Some(first_file) = files.first() {
            detect_file_feature(first_file, "")
        } else {
            "General".to_string()
        }
    });

    let symbols = symbols_opt.map(|s| s.to_vec()).unwrap_or_default();
    let now = chrono::Utc::now().to_rfc3339();

    if let Some(existing) = workflows
        .iter_mut()
        .find(|w| w.feature == feature_name && w.files == files && w.guidance == guidance)
    {
        existing.updated_at = now;
    } else {
        workflows.push(WorkflowGuide {
            feature: feature_name,
            files: files.to_vec(),
            symbols,
            guidance: guidance.to_string(),
            updated_at: now,
        });
    }

    if let Ok(serialized) = serde_json::to_string_pretty(&workflows) {
        let _ = fs::write(&wf_path, serialized);
    }
}

/// CLI Runner for `heald learn`
pub fn run(
    query: Option<&str>,
    scan: bool,
    record: bool,
    feature: Option<&str>,
    files: Option<&[String]>,
    notes: Option<&str>,
    json: bool,
) {
    let root = std::env::current_dir().unwrap_or_default();
    let local_base = root.join(".heald");

    if !local_base.exists() {
        crate::cmd::init::run(false);
    }

    if record {
        let notes_str = notes.unwrap_or("Learned pattern");
        let file_list = files.unwrap_or(&[]);
        record_learning_workflow(&local_base, feature, file_list, None, notes_str);
        println!(
            "Recorded workflow learning for feature '{}'.",
            feature.unwrap_or("Auto")
        );
        return;
    }

    let kb = if scan {
        println!("Scanning codebase symbols and features...");
        let mut new_kb = scan_codebase(&root);
        if let Some(old_kb) = load_knowledge(&local_base) {
            new_kb.workflows = old_kb.workflows;
        }
        save_knowledge(&local_base, &new_kb);
        println!(
            "Learned {} features across {} indexed files.",
            new_kb.features.len(),
            new_kb.file_index.len()
        );
        new_kb
    } else {
        load_or_refresh_knowledge(&root, &local_base)
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&kb).unwrap());
        return;
    }

    if let Some(q) = query {
        let matches = query_knowledge(&kb, q);
        if matches.is_empty() {
            println!("No learned features found matching query '{}'.", q);
            println!("Available features:");
            for f in &kb.features {
                println!("  - {} ({} files)", f.name, f.files.len());
            }
            return;
        }

        println!(
            "=== Heald Code Navigation & Learned Guidance for '{}' ===\n",
            q
        );
        for (feat, matched_files, _score) in matches.into_iter().take(5) {
            println!("🎯 Feature: {}", feat.name);
            println!("📁 Files to inspect:");
            for (file, matched_symbols) in matched_files {
                println!("  • `{}` ({})", file.path, file.layer);
                let display_syms = if !matched_symbols.is_empty() {
                    matched_symbols
                } else {
                    file.symbols.iter().collect()
                };

                for sym in display_syms.into_iter().take(8) {
                    let range = if let Some(end) = sym.end_line {
                        format!("L{}-L{}", sym.line, end)
                    } else {
                        format!("L{}", sym.line)
                    };
                    println!("    - `{}` [{}] ({})", sym.name, sym.kind, range);
                }
            }

            let feature_wfs: Vec<&WorkflowGuide> = kb
                .workflows
                .iter()
                .filter(|w| w.feature == feat.name)
                .collect();
            if !feature_wfs.is_empty() {
                println!("\n💡 Learned Workflows & What to do:");
                for wf in feature_wfs {
                    println!("  - {}", wf.guidance);
                }
            }
            println!();
        }
    } else {
        println!("=== Heald Learned Feature Index ===");
        println!(
            "Run `heald learn <feature-or-query>` or `heald locate <symbol>` to see exact files and line ranges.\n"
        );
        for feat in &kb.features {
            let top_files: Vec<String> =
                feat.files.iter().take(3).map(|f| f.path.clone()).collect();
            println!(
                "• **{}** ({} files): {}",
                feat.name,
                feat.files.len(),
                top_files.join(", ")
            );
        }
    }
}

pub fn run_locate(query: &str) {
    let root = std::env::current_dir().unwrap_or_default();
    let local_base = root.join(".heald");
    print!("{}", locate_symbol(&root, &local_base, query));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_classify_layer() {
        assert_eq!(classify_layer("src/routes/calendar.tsx"), "Route");
        assert_eq!(classify_layer("src/hooks/useCalendarSchedule.ts"), "Hook");
        assert_eq!(classify_layer("src/components/Button.tsx"), "Component");
        assert_eq!(classify_layer("src/stores/useInboxStore.ts"), "Store");
        assert_eq!(classify_layer("src/db/queries/recurring.ts"), "Database");
    }

    #[test]
    fn test_extract_symbols_ts() {
        let code = r#"
            export function parseRecurringTemplate(raw: string): ScheduleRule { return {}; }
            export const useCalendarSchedule = () => {};
            export const removeRecurringTask = mutation({});
        "#;
        let symbols = extract_symbols(code, "ts");
        assert_eq!(symbols.len(), 3);
        assert_eq!(symbols[0].name, "parseRecurringTemplate");
        assert_eq!(symbols[0].kind, "Function");
        assert!(symbols[0].end_line.is_some());
        assert_eq!(symbols[1].name, "useCalendarSchedule");
        assert_eq!(symbols[1].kind, "Hook");
        assert_eq!(symbols[2].name, "removeRecurringTask");
        assert_eq!(symbols[2].kind, "Mutation");
    }

    #[test]
    fn test_extract_symbols_rust() {
        let code = r#"
            /// Clean up memory docs.
            pub fn run_clean(dry_run: bool) -> usize {
                0
            }
            pub struct KnowledgeBase { pub name: String }
        "#;
        let symbols = extract_symbols(code, "rs");
        assert_eq!(symbols.len(), 2);
        assert_eq!(symbols[0].name, "run_clean");
        assert_eq!(symbols[0].line, 3);
        assert_eq!(symbols[0].end_line, Some(5));
        assert_eq!(symbols[0].doc.as_deref(), Some("Clean up memory docs."));
        assert!(
            symbols[0]
                .signature
                .as_deref()
                .unwrap()
                .contains("pub fn run_clean")
        );
        assert_eq!(symbols[1].name, "KnowledgeBase");
    }
}
