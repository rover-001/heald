use crate::bm25::tokenize;
use crate::xref::normalize_path;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Bounds for codebase scans. A heald command can run from any directory
/// (including a home directory), so scans must never walk an unbounded tree.
pub const MAX_SCAN_DEPTH: usize = 10;
pub(crate) const MAX_SCAN_FILES: usize = 1500;
pub(crate) const MAX_SCAN_FILE_BYTES: u64 = 2_000_000;

const PROJECT_MARKERS: &[&str] = &[
    "Cargo.toml",
    "package.json",
    "pyproject.toml",
    "go.mod",
    "pom.xml",
    "Gemfile",
    "build.gradle",
    "build.gradle.kts",
    ".git",
];

/// Directories that must be pruned before walking, not after reading every entry.
pub fn is_scan_excluded(path: &Path) -> bool {
    path.components().any(|component| {
        matches!(
            component.as_os_str().to_str(),
            Some(
                ".git"
                    | ".heald"
                    | "node_modules"
                    | "target"
                    | "dist"
                    | ".cache"
                    | ".local"
                    | ".cargo"
                    | ".rustup"
                    | ".npm"
                    | ".pnpm-store"
                    | ".venv"
                    | "venv"
                    | "__pycache__"
                    | "vendor"
                    | ".output"
                    | ".next"
                    | ".convex"
            )
        )
    })
}

/// Find the nearest project root at or above `start`; `None` for non-project
/// directories such as a home directory.
pub fn find_project_root(start: &Path) -> Option<PathBuf> {
    let mut candidate = Some(start);
    for _ in 0..8 {
        let dir = candidate?;
        if PROJECT_MARKERS
            .iter()
            .any(|marker| dir.join(marker).exists())
        {
            return Some(dir.to_path_buf());
        }
        // A local .heald bundle marks a workspace, but the home directory's
        // .heald is the global rules store, not a project root.
        if dirs::home_dir().as_deref() != Some(dir) && dir.join(".heald").is_dir() {
            return Some(dir.to_path_buf());
        }
        if dir.parent() == Some(dir) {
            break;
        }
        candidate = dir.parent();
    }
    None
}

pub fn empty_knowledge() -> KnowledgeBase {
    KnowledgeBase {
        last_scanned: String::new(),
        features: Vec::new(),
        file_index: HashMap::new(),
        workflows: Vec::new(),
    }
}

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

pub(crate) fn fnv1a_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{:016x}", hash)
}

pub(crate) fn file_mtime_secs(path: &Path) -> Option<u64> {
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

fn node_text<'a>(content: &'a str, node: tree_sitter::Node) -> &'a str {
    node.utf8_text(content.as_bytes()).unwrap_or("")
}

fn extract_ast_signature(content: &str, node: tree_sitter::Node) -> Option<String> {
    let raw = node_text(content, node);
    let head = raw.split('{').next().unwrap_or(raw);
    let first_part = head.lines().next().unwrap_or(head).trim();
    let cleaned = first_part
        .trim_end_matches(':')
        .trim_end_matches("=>")
        .trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.chars().take(120).collect())
    }
}

fn extract_python_docstring(content: &str, def_node: tree_sitter::Node) -> Option<String> {
    let body = def_node.child_by_field_name("body")?;
    let mut cursor = body.walk();
    if let Some(child) = body.named_children(&mut cursor).next()
        && child.kind() == "expression_statement"
    {
        let mut inner = child.walk();
        for expr in child.named_children(&mut inner) {
            if expr.kind() == "string" {
                let raw = node_text(content, expr)
                    .trim()
                    .trim_start_matches("\"\"\"")
                    .trim_end_matches("\"\"\"")
                    .trim_start_matches("'''")
                    .trim_end_matches("'''")
                    .trim_matches('"')
                    .trim_matches('\'')
                    .trim();
                if !raw.is_empty() {
                    return Some(
                        raw.lines()
                            .next()
                            .unwrap_or(raw)
                            .trim()
                            .chars()
                            .take(160)
                            .collect(),
                    );
                }
            }
        }
    }
    None
}

fn js_ts_symbol_kind(name: &str, is_jsx: bool) -> &'static str {
    if name.starts_with("use")
        && name.len() > 3
        && name.chars().nth(3).is_some_and(|c| c.is_uppercase())
    {
        "Hook"
    } else if (is_jsx || name.chars().next().is_some_and(|c| c.is_uppercase()))
        && name.chars().next().is_some_and(|c| c.is_uppercase())
    {
        "Component"
    } else {
        "Function"
    }
}

fn collect_rust_ast(
    node: tree_sitter::Node,
    content: &str,
    lines: &[&str],
    out: &mut Vec<SymbolInfo>,
) {
    match node.kind() {
        "function_item" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let start = node.start_position().row + 1;
                let end = node.end_position().row + 1;
                out.push(SymbolInfo {
                    name: node_text(content, name_node).to_string(),
                    kind: "Function".to_string(),
                    line: start,
                    end_line: Some(end),
                    signature: extract_ast_signature(content, node),
                    doc: extract_preceding_doc(lines, start - 1),
                });
            }
            return;
        }
        "struct_item" | "enum_item" | "trait_item" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let start = node.start_position().row + 1;
                let end = node.end_position().row + 1;
                out.push(SymbolInfo {
                    name: node_text(content, name_node).to_string(),
                    kind: "Type".to_string(),
                    line: start,
                    end_line: Some(end),
                    signature: extract_ast_signature(content, node),
                    doc: extract_preceding_doc(lines, start - 1),
                });
            }
            return;
        }
        _ => {}
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_rust_ast(child, content, lines, out);
    }
}

fn collect_python_ast(
    node: tree_sitter::Node,
    content: &str,
    lines: &[&str],
    out: &mut Vec<SymbolInfo>,
) {
    match node.kind() {
        "function_definition" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let start = node.start_position().row + 1;
                let end = node.end_position().row + 1;
                let doc = extract_python_docstring(content, node)
                    .or_else(|| extract_preceding_doc(lines, start - 1));
                out.push(SymbolInfo {
                    name: node_text(content, name_node).to_string(),
                    kind: "Function".to_string(),
                    line: start,
                    end_line: Some(end),
                    signature: extract_ast_signature(content, node),
                    doc,
                });
            }
            return;
        }
        "class_definition" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let start = node.start_position().row + 1;
                let end = node.end_position().row + 1;
                let doc = extract_python_docstring(content, node)
                    .or_else(|| extract_preceding_doc(lines, start - 1));
                out.push(SymbolInfo {
                    name: node_text(content, name_node).to_string(),
                    kind: "Class".to_string(),
                    line: start,
                    end_line: Some(end),
                    signature: extract_ast_signature(content, node),
                    doc,
                });
            }
            if let Some(body) = node.child_by_field_name("body") {
                let mut cursor = body.walk();
                for child in body.named_children(&mut cursor) {
                    collect_python_ast(child, content, lines, out);
                }
            }
            return;
        }
        _ => {}
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_python_ast(child, content, lines, out);
    }
}

fn collect_go_ast(
    node: tree_sitter::Node,
    content: &str,
    lines: &[&str],
    out: &mut Vec<SymbolInfo>,
) {
    match node.kind() {
        "function_declaration" | "method_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let start = node.start_position().row + 1;
                let end = node.end_position().row + 1;
                out.push(SymbolInfo {
                    name: node_text(content, name_node).to_string(),
                    kind: "Function".to_string(),
                    line: start,
                    end_line: Some(end),
                    signature: extract_ast_signature(content, node),
                    doc: extract_preceding_doc(lines, start - 1),
                });
            }
            return;
        }
        "type_spec" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let start = node.start_position().row + 1;
                let end = node.end_position().row + 1;
                out.push(SymbolInfo {
                    name: node_text(content, name_node).to_string(),
                    kind: "Type".to_string(),
                    line: start,
                    end_line: Some(end),
                    signature: extract_ast_signature(content, node),
                    doc: extract_preceding_doc(lines, start - 1),
                });
            }
            return;
        }
        _ => {}
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_go_ast(child, content, lines, out);
    }
}

fn collect_js_ts_ast(
    node: tree_sitter::Node,
    content: &str,
    lines: &[&str],
    is_jsx: bool,
    out: &mut Vec<SymbolInfo>,
) {
    match node.kind() {
        "function_declaration" | "generator_function_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = node_text(content, name_node).to_string();
                let start = node.start_position().row + 1;
                let end = node.end_position().row + 1;
                out.push(SymbolInfo {
                    kind: js_ts_symbol_kind(&name, is_jsx).to_string(),
                    name,
                    line: start,
                    end_line: Some(end),
                    signature: extract_ast_signature(content, node),
                    doc: extract_preceding_doc(lines, start - 1),
                });
            }
            return;
        }
        "class_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let start = node.start_position().row + 1;
                let end = node.end_position().row + 1;
                out.push(SymbolInfo {
                    name: node_text(content, name_node).to_string(),
                    kind: "Class".to_string(),
                    line: start,
                    end_line: Some(end),
                    signature: extract_ast_signature(content, node),
                    doc: extract_preceding_doc(lines, start - 1),
                });
            }
            if let Some(body) = node.child_by_field_name("body") {
                let mut cursor = body.walk();
                for child in body.named_children(&mut cursor) {
                    if child.kind() == "method_definition"
                        && let Some(mname) = child.child_by_field_name("name")
                    {
                        let start = child.start_position().row + 1;
                        let end = child.end_position().row + 1;
                        out.push(SymbolInfo {
                            name: node_text(content, mname).to_string(),
                            kind: "Function".to_string(),
                            line: start,
                            end_line: Some(end),
                            signature: extract_ast_signature(content, child),
                            doc: extract_preceding_doc(lines, start - 1),
                        });
                    }
                }
            }
            return;
        }
        "interface_declaration" | "type_alias_declaration" | "enum_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let start = node.start_position().row + 1;
                let end = node.end_position().row + 1;
                out.push(SymbolInfo {
                    name: node_text(content, name_node).to_string(),
                    kind: "Type".to_string(),
                    line: start,
                    end_line: Some(end),
                    signature: extract_ast_signature(content, node),
                    doc: extract_preceding_doc(lines, start - 1),
                });
            }
            return;
        }
        "lexical_declaration" | "variable_declaration" => {
            let decl_start = node.start_position().row + 1;
            let decl_end = node.end_position().row + 1;
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                if child.kind() == "variable_declarator"
                    && let Some(name_node) = child.child_by_field_name("name")
                    && let Some(val_node) = child.child_by_field_name("value")
                {
                    let name = node_text(content, name_node).to_string();
                    let vk = val_node.kind();
                    if vk == "arrow_function" || vk == "function_expression" || vk == "function" {
                        out.push(SymbolInfo {
                            kind: js_ts_symbol_kind(&name, is_jsx).to_string(),
                            name,
                            line: decl_start,
                            end_line: Some(decl_end),
                            signature: extract_ast_signature(content, node),
                            doc: extract_preceding_doc(lines, decl_start - 1),
                        });
                    } else if vk == "call_expression" {
                        let call_txt = node_text(content, val_node);
                        let kind = if call_txt.starts_with("mutation(")
                            || call_txt.starts_with("internalMutation(")
                        {
                            Some("Mutation")
                        } else if call_txt.starts_with("query(")
                            || call_txt.starts_with("internalQuery(")
                        {
                            Some("Query")
                        } else if call_txt.starts_with("action(")
                            || call_txt.starts_with("internalAction(")
                        {
                            Some("Action")
                        } else {
                            None
                        };
                        if let Some(k) = kind {
                            out.push(SymbolInfo {
                                name,
                                kind: k.to_string(),
                                line: decl_start,
                                end_line: Some(decl_end),
                                signature: extract_ast_signature(content, node),
                                doc: extract_preceding_doc(lines, decl_start - 1),
                            });
                        }
                    }
                }
            }
            return;
        }
        _ => {}
    }

    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_js_ts_ast(child, content, lines, is_jsx, out);
    }
}

/// Extract symbols (functions, hooks, components, queries, types) using tree-sitter ASTs.
pub fn extract_symbols(content: &str, file_ext: &str) -> Vec<SymbolInfo> {
    let mut parser = tree_sitter::Parser::new();
    let language: tree_sitter::Language = match file_ext {
        "rs" => tree_sitter_rust::LANGUAGE.into(),
        "py" => tree_sitter_python::LANGUAGE.into(),
        "go" => tree_sitter_go::LANGUAGE.into(),
        "js" | "jsx" => tree_sitter_javascript::LANGUAGE.into(),
        "ts" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        _ => return Vec::new(),
    };

    if parser.set_language(&language).is_err() {
        return Vec::new();
    }

    let Some(tree) = parser.parse(content, None) else {
        return Vec::new();
    };

    let lines: Vec<&str> = content.lines().collect();
    let mut symbols = Vec::new();
    let root = tree.root_node();

    match file_ext {
        "rs" => collect_rust_ast(root, content, &lines, &mut symbols),
        "py" => collect_python_ast(root, content, &lines, &mut symbols),
        "go" => collect_go_ast(root, content, &lines, &mut symbols),
        "js" | "jsx" | "ts" | "tsx" => {
            collect_js_ts_ast(
                root,
                content,
                &lines,
                file_ext == "jsx" || file_ext == "tsx",
                &mut symbols,
            );
        }
        _ => {}
    }

    symbols
}

/// Scan project codebase and build knowledge base
pub fn scan_codebase(root: &Path) -> KnowledgeBase {
    let mut feature_groups: HashMap<String, Vec<LearnedFile>> = HashMap::new();
    let mut file_index = HashMap::new();

    let walker = ignore::WalkBuilder::new(root)
        .hidden(true)
        .max_depth(Some(MAX_SCAN_DEPTH))
        .filter_entry(|entry| !is_scan_excluded(entry.path()))
        .build();

    let mut scanned_files = 0usize;
    for entry in walker.flatten() {
        if scanned_files >= MAX_SCAN_FILES {
            break;
        }
        let path = entry.path();
        if !path.is_file() || is_scan_excluded(path) {
            continue;
        }
        if fs::metadata(path)
            .map(|meta| meta.len() > MAX_SCAN_FILE_BYTES)
            .unwrap_or(true)
        {
            continue;
        }
        scanned_files += 1;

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
    if find_project_root(root).is_none() {
        return empty_knowledge();
    }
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
    let q_lower = query.trim().to_lowercase();
    let q_tokens = tokenize(query);

    #[derive(Clone)]
    struct Hit {
        score: i32,
        path: String,
        layer: String,
        sym: SymbolInfo,
    }

    let score_symbol = |path: &str, layer: &str, sym: &SymbolInfo, hits: &mut Vec<Hit>| {
        let path_lower = path.to_lowercase();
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
                path: path.to_string(),
                layer: layer.to_string(),
                sym: sym.clone(),
            });
        }
    };

    // Fast path: query the incremental Rust/TS/JS code graph instead of rescanning features.json.
    let (graph, _) = crate::graph::refresh_graph(root, local_base, false);
    let mut hits: Vec<Hit> = Vec::new();
    for entry in graph.files.values() {
        for sym in &entry.symbols {
            score_symbol(&entry.path, &entry.layer, sym, &mut hits);
        }
    }

    // Fallback for non-graph languages (e.g., Python/Go) if nothing matched in graph.
    if hits.is_empty() {
        let kb = load_or_refresh_knowledge(root, local_base);
        for feat in &kb.features {
            for file in &feat.files {
                if !graph.files.contains_key(&file.path) {
                    for sym in &file.symbols {
                        score_symbol(&file.path, &file.layer, sym, &mut hits);
                    }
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
    if find_project_root(&root).is_none() {
        return;
    }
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

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!("{}-{}-{}", prefix, std::process::id(), nanos))
    }

    #[test]
    fn test_find_project_root() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert_eq!(find_project_root(repo).as_deref(), Some(repo));

        let temp = unique_temp_dir("heald-nonproject-");
        fs::create_dir_all(&temp).unwrap();
        assert_eq!(find_project_root(&temp), None);
        fs::remove_dir_all(&temp).unwrap();
    }

    #[test]
    fn test_scan_excluded_dirs() {
        assert!(is_scan_excluded(Path::new("/home/rover/.cache/foo.rs")));
        assert!(is_scan_excluded(Path::new("/repo/node_modules/foo.ts")));
        assert!(!is_scan_excluded(Path::new("/repo/src/main.rs")));
    }

    #[test]
    fn test_scan_codebase_prunes_hidden_dirs() {
        let temp = unique_temp_dir("heald-scan-");
        let src = temp.join("src");
        let cache = temp.join(".cache");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&cache).unwrap();
        fs::write(temp.join("Cargo.toml"), "[package]\n").unwrap();
        fs::write(src.join("main.rs"), "pub fn alpha() {}\n").unwrap();
        fs::write(cache.join("hidden.rs"), "pub fn beta() {}\n").unwrap();

        let kb = scan_codebase(&temp);
        let names: Vec<String> = kb
            .features
            .iter()
            .flat_map(|feature| feature.files.iter())
            .flat_map(|file| file.symbols.iter().map(|symbol| symbol.name.clone()))
            .collect();
        assert!(names.iter().any(|name| name == "alpha"));
        assert!(!names.iter().any(|name| name == "beta"));

        fs::remove_dir_all(&temp).unwrap();
    }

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

    #[test]
    fn test_extract_symbols_python() {
        let code = "class AuthService:\n    \"\"\"Handle auth.\"\"\"\n    def verify_user(self, uid: str) -> bool:\n        return True\n\ndef standalone_fn(x: int) -> int:\n    return x + 1\n";
        let symbols = extract_symbols(code, "py");
        assert_eq!(symbols.len(), 3);
        assert_eq!(symbols[0].name, "AuthService");
        assert_eq!(symbols[0].kind, "Class");
        assert_eq!(symbols[0].line, 1);
        assert_eq!(symbols[0].end_line, Some(4));
        assert_eq!(symbols[0].doc.as_deref(), Some("Handle auth."));
        assert_eq!(symbols[1].name, "verify_user");
        assert_eq!(symbols[1].line, 3);
        assert_eq!(symbols[1].end_line, Some(4));
        assert_eq!(symbols[2].name, "standalone_fn");
        assert_eq!(symbols[2].line, 6);
        assert_eq!(symbols[2].end_line, Some(7));
    }

    #[test]
    fn test_extract_symbols_go() {
        let code = "package main\n\ntype Server struct {\n    Port int\n}\n\nfunc (s *Server) Start() error {\n    return nil\n}\n\nfunc Helper() int {\n    return 42\n}\n";
        let symbols = extract_symbols(code, "go");
        assert_eq!(symbols.len(), 3);
        assert_eq!(symbols[0].name, "Server");
        assert_eq!(symbols[0].kind, "Type");
        assert_eq!(symbols[0].line, 3);
        assert_eq!(symbols[0].end_line, Some(5));
        assert_eq!(symbols[1].name, "Start");
        assert_eq!(symbols[1].line, 7);
        assert_eq!(symbols[1].end_line, Some(9));
        assert_eq!(symbols[2].name, "Helper");
        assert_eq!(symbols[2].line, 11);
        assert_eq!(symbols[2].end_line, Some(13));
    }

    #[test]
    fn test_extract_symbols_js_jsx_tsx() {
        let js_code = "export function fetchItems() {\n  return [];\n}\nconst useCounter = () => {\n  return 0;\n};\n";
        let js_syms = extract_symbols(js_code, "js");
        assert_eq!(js_syms.len(), 2);
        assert_eq!(js_syms[0].name, "fetchItems");
        assert_eq!(js_syms[0].line, 1);
        assert_eq!(js_syms[0].end_line, Some(3));
        assert_eq!(js_syms[1].name, "useCounter");
        assert_eq!(js_syms[1].kind, "Hook");
        assert_eq!(js_syms[1].line, 4);
        assert_eq!(js_syms[1].end_line, Some(6));

        let jsx_code = "export function CardView() {\n  return <div />;\n}\n";
        let jsx_syms = extract_symbols(jsx_code, "jsx");
        assert_eq!(jsx_syms.len(), 1);
        assert_eq!(jsx_syms[0].name, "CardView");
        assert_eq!(jsx_syms[0].kind, "Component");
        assert_eq!(jsx_syms[0].line, 1);
        assert_eq!(jsx_syms[0].end_line, Some(3));

        let tsx_code = "export interface Props { id: string }\nexport function UserBadge(p: Props) {\n  return <span>{p.id}</span>;\n}\n";
        let tsx_syms = extract_symbols(tsx_code, "tsx");
        assert_eq!(tsx_syms.len(), 2);
        assert_eq!(tsx_syms[0].name, "Props");
        assert_eq!(tsx_syms[0].kind, "Type");
        assert_eq!(tsx_syms[0].line, 1);
        assert_eq!(tsx_syms[0].end_line, Some(1));
        assert_eq!(tsx_syms[1].name, "UserBadge");
        assert_eq!(tsx_syms[1].kind, "Component");
        assert_eq!(tsx_syms[1].line, 2);
        assert_eq!(tsx_syms[1].end_line, Some(4));
    }
}
