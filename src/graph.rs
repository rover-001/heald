use crate::bm25::tokenize;
use crate::cmd::learn::{
    MAX_SCAN_DEPTH, MAX_SCAN_FILE_BYTES, MAX_SCAN_FILES, SymbolInfo, classify_layer,
    extract_symbols, file_mtime_secs, find_project_root, fnv1a_hex, is_scan_excluded,
};
use crate::xref::{find_references, get_memory_docs, normalize_path};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub const GRAPH_VERSION: u32 = 1;
const GRAPH_FILE_NAME: &str = "graph.json";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    Imports,
    Calls,
    Extends,
    References,
}

impl std::fmt::Display for EdgeKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EdgeKind::Imports => write!(f, "imports"),
            EdgeKind::Calls => write!(f, "calls"),
            EdgeKind::Extends => write!(f, "extends"),
            EdgeKind::References => write!(f, "references"),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    Exact,
    Heuristic,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RawEdge {
    pub source_symbol: Option<String>,
    pub target: String,
    #[serde(default)]
    pub target_path_hint: Option<String>,
    pub kind: EdgeKind,
    pub line: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResolvedEdge {
    pub from_file: String,
    pub from_symbol: Option<String>,
    pub to_file: String,
    pub to_symbol: Option<String>,
    pub kind: EdgeKind,
    pub resolution: Resolution,
    pub line: usize,
    #[serde(default)]
    pub dirty: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileGraphEntry {
    pub path: String,
    pub ext: String,
    pub hash: String,
    pub mtime_secs: u64,
    pub size: u64,
    pub layer: String,
    pub symbols: Vec<SymbolInfo>,
    pub raw_edges: Vec<RawEdge>,
    #[serde(default)]
    pub dirty: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignatureChange {
    pub file: String,
    pub symbol: String,
    pub old_signature: String,
    pub new_signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphIndex {
    pub version: u32,
    pub last_updated: String,
    pub files: BTreeMap<String, FileGraphEntry>,
    pub edges: Vec<ResolvedEdge>,
}

impl Default for GraphIndex {
    fn default() -> Self {
        Self {
            version: GRAPH_VERSION,
            last_updated: String::new(),
            files: BTreeMap::new(),
            edges: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RefreshStats {
    pub reindexed_files: usize,
    pub added_files: usize,
    pub deleted_files: usize,
    pub unchanged_files: usize,
    pub dirty_files: usize,
    pub full_scan: bool,
    pub elapsed_ms: u128,
    pub signature_changes: Vec<SignatureChange>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExploreDirection {
    Callers,
    Callees,
    Both,
}

impl ExploreDirection {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_lowercase().as_str() {
            "callers" | "in" | "incoming" => Self::Callers,
            "callees" | "out" | "outgoing" => Self::Callees,
            _ => Self::Both,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExploreSeed {
    pub file: String,
    pub symbol: String,
    pub kind: String,
    pub layer: String,
    pub line: usize,
    pub end_line: Option<usize>,
    pub signature: Option<String>,
    pub doc: Option<String>,
    pub dirty: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExploreHop {
    pub depth: usize,
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
    pub resolution: Resolution,
    pub line: usize,
    pub dirty: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExploreMemoryLink {
    pub file: String,
    pub title: String,
    pub doc_file: String,
    pub snippet: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExploreResult {
    pub query: String,
    pub freshness: RefreshStats,
    pub seeds: Vec<ExploreSeed>,
    pub callers: Vec<ExploreHop>,
    pub callees: Vec<ExploreHop>,
    pub impacted_tests: Vec<String>,
    pub coupled_files: Vec<String>,
    pub memory_links: Vec<ExploreMemoryLink>,
    pub signature_changes: Vec<SignatureChange>,
}

const NOISE_CALL_NAMES: &[&str] = &[
    // Rust common std/method noise
    "unwrap",
    "unwrap_or",
    "unwrap_or_default",
    "unwrap_or_else",
    "expect",
    "clone",
    "to_string",
    "to_owned",
    "to_vec",
    "push",
    "pop",
    "insert",
    "remove",
    "get",
    "get_mut",
    "contains",
    "contains_key",
    "is_empty",
    "is_some",
    "is_none",
    "is_ok",
    "is_err",
    "len",
    "iter",
    "into_iter",
    "collect",
    "map",
    "filter",
    "filter_map",
    "flat_map",
    "find",
    "any",
    "all",
    "fold",
    "enumerate",
    "take",
    "skip",
    "sort",
    "sort_by",
    "sort_by_key",
    "dedup",
    "reverse",
    "join",
    "split",
    "trim",
    "trim_start",
    "trim_end",
    "trim_start_matches",
    "trim_end_matches",
    "replace",
    "starts_with",
    "ends_with",
    "to_lowercase",
    "to_uppercase",
    "as_str",
    "as_ref",
    "as_deref",
    "as_bytes",
    "from",
    "into",
    "default",
    "new",
    "ok",
    "err",
    "some",
    "none",
    "or",
    "or_else",
    "and_then",
    "map_err",
    "lines",
    "chars",
    "bytes",
    "display",
    "exists",
    "is_file",
    "is_dir",
    "parent",
    "file_name",
    "file_stem",
    "extension",
    "strip_prefix",
    "with_capacity",
    "push_str",
    "clear",
    "extend",
    "entry",
    "or_default",
    "println",
    "eprintln",
    "format",
    "write",
    "writeln",
    "vec",
    "assert",
    "assert_eq",
    "assert_ne",
    "panic",
    "dbg",
    "matches",
    "json",
    // JS/TS common noise
    "log",
    "warn",
    "error",
    "info",
    "debug",
    "parse",
    "stringify",
    "keys",
    "values",
    "entries",
    "slice",
    "splice",
    "includes",
    "indexOf",
    "forEach",
    "reduce",
    "concat",
    "resolve",
    "reject",
    "then",
    "catch",
    "finally",
    "setTimeout",
    "setInterval",
    "clearTimeout",
    "clearInterval",
    "require",
    "fetch",
    "toLowerCase",
    "toUpperCase",
    "test",
    "exec",
    "match",
    "has",
    "set",
    "add",
    "delete",
    "shift",
    "unshift",
    "flat",
    "sort",
    "bind",
    "call",
    "apply",
];

fn is_noise_name(name: &str) -> bool {
    name.len() < 2 || NOISE_CALL_NAMES.contains(&name)
}

pub fn is_graph_supported_ext(ext: &str) -> bool {
    matches!(ext, "rs" | "ts" | "tsx" | "js" | "jsx")
}

pub fn is_test_file(path: &str) -> bool {
    let lower = path.to_lowercase();
    lower.starts_with("tests/")
        || lower.contains("/tests/")
        || lower.contains("__tests__/")
        || lower.ends_with("_test.rs")
        || lower.ends_with("_tests.rs")
        || lower.ends_with(".test.ts")
        || lower.ends_with(".test.tsx")
        || lower.ends_with(".test.js")
        || lower.ends_with(".test.jsx")
        || lower.ends_with(".spec.ts")
        || lower.ends_with(".spec.tsx")
        || lower.ends_with(".spec.js")
        || lower.ends_with(".spec.jsx")
}

fn node_text<'a>(content: &'a str, node: tree_sitter::Node) -> &'a str {
    node.utf8_text(content.as_bytes()).unwrap_or("")
}

fn clean_import_literal(raw: &str) -> String {
    raw.trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim_matches('`')
        .to_string()
}

/// Extract Rust `use` paths expanded from braced lists (e.g. `crate::a::{b, c}`).
fn expand_rust_use_tree(node: tree_sitter::Node, content: &str, prefix: &str, out: &mut Vec<String>) {
    match node.kind() {
        "scoped_use_list" => {
            let new_prefix = if let Some(path_node) = node.child_by_field_name("path") {
                let p = node_text(content, path_node).trim();
                if prefix.is_empty() {
                    p.to_string()
                } else {
                    format!("{}::{}", prefix, p)
                }
            } else {
                prefix.to_string()
            };
            if let Some(list_node) = node.child_by_field_name("list") {
                let mut cursor = list_node.walk();
                for child in list_node.named_children(&mut cursor) {
                    expand_rust_use_tree(child, content, &new_prefix, out);
                }
            }
        }
        "use_as_clause" => {
            if let Some(path_node) = node.child_by_field_name("path") {
                let p = node_text(content, path_node).trim();
                let full = if prefix.is_empty() {
                    p.to_string()
                } else {
                    format!("{}::{}", prefix, p)
                };
                out.push(full);
            }
        }
        "scoped_identifier" | "identifier" | "crate" | "super" | "self" => {
            let p = node_text(content, node).trim();
            if p == "self" {
                if !prefix.is_empty() {
                    out.push(prefix.to_string());
                }
            } else if !p.is_empty() {
                let full = if prefix.is_empty() {
                    p.to_string()
                } else {
                    format!("{}::{}", prefix, p)
                };
                out.push(full);
            }
        }
        "use_wildcard" => {
            if !prefix.is_empty() {
                out.push(prefix.to_string());
            }
        }
        _ => {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                expand_rust_use_tree(child, content, prefix, out);
            }
        }
    }
}

fn collect_rust_edges(
    node: tree_sitter::Node,
    content: &str,
    current_symbol: Option<&str>,
    out: &mut Vec<RawEdge>,
) {
    let line = node.start_position().row + 1;
    match node.kind() {
        "use_declaration" => {
            if let Some(arg) = node.child_by_field_name("argument") {
                let mut paths = Vec::new();
                expand_rust_use_tree(arg, content, "", &mut paths);
                for p in paths {
                    if p.starts_with("crate::")
                        || p.starts_with("super::")
                        || p.starts_with("self::")
                    {
                        let target = p.rsplit("::").next().unwrap_or(&p).to_string();
                        out.push(RawEdge {
                            source_symbol: current_symbol.map(|s| s.to_string()),
                            target,
                            target_path_hint: Some(p),
                            kind: EdgeKind::Imports,
                            line,
                        });
                    }
                }
            }
            return;
        }
        "mod_item" => {
            // Only external module declarations `mod foo;` (no inline body)
            if node.child_by_field_name("body").is_none()
                && let Some(name_node) = node.child_by_field_name("name")
            {
                let mod_name = node_text(content, name_node).trim().to_string();
                if !mod_name.is_empty() {
                    out.push(RawEdge {
                        source_symbol: current_symbol.map(|s| s.to_string()),
                        target: mod_name.clone(),
                        target_path_hint: Some(format!("self::{}", mod_name)),
                        kind: EdgeKind::Imports,
                        line,
                    });
                }
            }
            // Fall through if inline module has body
            if node.child_by_field_name("body").is_none() {
                return;
            }
        }
        "impl_item" => {
            if let (Some(trait_node), Some(type_node)) = (
                node.child_by_field_name("trait"),
                node.child_by_field_name("type"),
            ) {
                let trait_text = node_text(content, trait_node)
                    .split('<')
                    .next()
                    .unwrap_or("")
                    .trim();
                let trait_name = trait_text.rsplit("::").next().unwrap_or(trait_text);
                let type_text = node_text(content, type_node)
                    .split('<')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if !trait_name.is_empty() {
                    out.push(RawEdge {
                        source_symbol: Some(type_text),
                        target: trait_name.to_string(),
                        target_path_hint: if trait_text.contains("::") {
                            Some(trait_text.to_string())
                        } else {
                            None
                        },
                        kind: EdgeKind::Extends,
                        line,
                    });
                }
            }
            let type_name = node
                .child_by_field_name("type")
                .map(|n| {
                    node_text(content, n)
                        .split('<')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_string()
                });
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                collect_rust_edges(child, content, type_name.as_deref(), out);
            }
            return;
        }
        "function_item" => {
            let fn_name = node
                .child_by_field_name("name")
                .map(|n| node_text(content, n).to_string());
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                collect_rust_edges(child, content, fn_name.as_deref().or(current_symbol), out);
            }
            return;
        }
        "call_expression" => {
            if let Some(func_node) = node.child_by_field_name("function") {
                match func_node.kind() {
                    "identifier" => {
                        let name = node_text(content, func_node).trim();
                        if !is_noise_name(name) {
                            out.push(RawEdge {
                                source_symbol: current_symbol.map(|s| s.to_string()),
                                target: name.to_string(),
                                target_path_hint: None,
                                kind: EdgeKind::Calls,
                                line,
                            });
                        }
                    }
                    "scoped_identifier" => {
                        let full = node_text(content, func_node).trim();
                        let name = full.rsplit("::").next().unwrap_or(full);
                        if !is_noise_name(name) {
                            let hint = if full.starts_with("crate::")
                                || full.starts_with("super::")
                                || full.starts_with("self::")
                            {
                                Some(full.to_string())
                            } else {
                                None
                            };
                            out.push(RawEdge {
                                source_symbol: current_symbol.map(|s| s.to_string()),
                                target: name.to_string(),
                                target_path_hint: hint,
                                kind: EdgeKind::Calls,
                                line,
                            });
                        }
                    }
                    "field_expression" => {
                        if let Some(field) = func_node.child_by_field_name("field") {
                            let name = node_text(content, field).trim();
                            if !is_noise_name(name) {
                                out.push(RawEdge {
                                    source_symbol: current_symbol.map(|s| s.to_string()),
                                    target: name.to_string(),
                                    target_path_hint: None,
                                    kind: EdgeKind::Calls,
                                    line,
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
            // Still walk arguments for nested calls
            if let Some(args) = node.child_by_field_name("arguments") {
                let mut cursor = args.walk();
                for child in args.named_children(&mut cursor) {
                    collect_rust_edges(child, content, current_symbol, out);
                }
            }
            return;
        }
        "macro_invocation" => {
            if let Some(mac) = node.child_by_field_name("macro") {
                let full = node_text(content, mac).trim();
                let name = full.rsplit("::").next().unwrap_or(full);
                if !is_noise_name(name) {
                    out.push(RawEdge {
                        source_symbol: current_symbol.map(|s| s.to_string()),
                        target: name.to_string(),
                        target_path_hint: None,
                        kind: EdgeKind::Calls,
                        line,
                    });
                }
            }
        }
        _ => {}
    }

    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_rust_edges(child, content, current_symbol, out);
    }
}

fn collect_js_ts_edges(
    node: tree_sitter::Node,
    content: &str,
    current_symbol: Option<&str>,
    out: &mut Vec<RawEdge>,
) {
    let line = node.start_position().row + 1;
    match node.kind() {
        "import_statement" | "export_statement" => {
            if let Some(src_node) = node.child_by_field_name("source") {
                let mod_path = clean_import_literal(node_text(content, src_node));
                if mod_path.starts_with('.') || mod_path.starts_with("@/") {
                    out.push(RawEdge {
                        source_symbol: None,
                        target: mod_path.clone(),
                        target_path_hint: Some(mod_path),
                        kind: EdgeKind::Imports,
                        line,
                    });
                }
            }
            if node.kind() == "import_statement" {
                return;
            }
        }
        "function_declaration" | "generator_function_declaration" | "method_definition" => {
            let fn_name = node
                .child_by_field_name("name")
                .map(|n| node_text(content, n).to_string());
            if let Some(body) = node.child_by_field_name("body") {
                collect_js_ts_edges(body, content, fn_name.as_deref().or(current_symbol), out);
            }
            return;
        }
        "class_declaration" => {
            let class_name = node
                .child_by_field_name("name")
                .map(|n| node_text(content, n).to_string());
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                if child.kind() == "class_heritage" {
                    let mut hc = child.walk();
                    for clause in child.named_children(&mut hc) {
                        let mut cc = clause.walk();
                        for item in clause.named_children(&mut cc) {
                            let target = node_text(content, item)
                                .split('<')
                                .next()
                                .unwrap_or("")
                                .trim();
                            if !target.is_empty() && !matches!(target, "extends" | "implements") {
                                out.push(RawEdge {
                                    source_symbol: class_name.clone(),
                                    target: target.to_string(),
                                    target_path_hint: None,
                                    kind: EdgeKind::Extends,
                                    line,
                                });
                            }
                        }
                    }
                } else {
                    collect_js_ts_edges(child, content, class_name.as_deref(), out);
                }
            }
            return;
        }
        "interface_declaration" => {
            let iface_name = node
                .child_by_field_name("name")
                .map(|n| node_text(content, n).to_string());
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                if child.kind() == "extends_type_clause" {
                    let mut ec = child.walk();
                    for item in child.named_children(&mut ec) {
                        let target = node_text(content, item)
                            .split('<')
                            .next()
                            .unwrap_or("")
                            .trim();
                        if !target.is_empty() {
                            out.push(RawEdge {
                                source_symbol: iface_name.clone(),
                                target: target.to_string(),
                                target_path_hint: None,
                                kind: EdgeKind::Extends,
                                line,
                            });
                        }
                    }
                }
            }
            return;
        }
        "variable_declarator" => {
            let var_name = node
                .child_by_field_name("name")
                .map(|n| node_text(content, n).to_string());
            if let Some(val) = node.child_by_field_name("value") {
                let sym = if matches!(
                    val.kind(),
                    "arrow_function" | "function_expression" | "function"
                ) {
                    var_name.as_deref().or(current_symbol)
                } else {
                    current_symbol
                };
                collect_js_ts_edges(val, content, sym, out);
            }
            return;
        }
        "call_expression" => {
            if let Some(func_node) = node.child_by_field_name("function") {
                let func_text = node_text(content, func_node).trim();
                // Handle CommonJS require("...")
                if func_text == "require"
                    && let Some(args) = node.child_by_field_name("arguments")
                {
                    let mut ac = args.walk();
                    if let Some(first) = args.named_children(&mut ac).next() {
                        let mod_path = clean_import_literal(node_text(content, first));
                        if mod_path.starts_with('.') || mod_path.starts_with("@/") {
                            out.push(RawEdge {
                                source_symbol: current_symbol.map(|s| s.to_string()),
                                target: mod_path.clone(),
                                target_path_hint: Some(mod_path),
                                kind: EdgeKind::Imports,
                                line,
                            });
                        }
                    }
                } else {
                    match func_node.kind() {
                        "identifier" => {
                            if !is_noise_name(func_text) {
                                out.push(RawEdge {
                                    source_symbol: current_symbol.map(|s| s.to_string()),
                                    target: func_text.to_string(),
                                    target_path_hint: None,
                                    kind: EdgeKind::Calls,
                                    line,
                                });
                            }
                        }
                        "member_expression" => {
                            if let Some(prop) = func_node.child_by_field_name("property") {
                                let prop_name = node_text(content, prop).trim();
                                if !is_noise_name(prop_name) {
                                    out.push(RawEdge {
                                        source_symbol: current_symbol.map(|s| s.to_string()),
                                        target: prop_name.to_string(),
                                        target_path_hint: None,
                                        kind: EdgeKind::Calls,
                                        line,
                                    });
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            if let Some(args) = node.child_by_field_name("arguments") {
                let mut cursor = args.walk();
                for child in args.named_children(&mut cursor) {
                    collect_js_ts_edges(child, content, current_symbol, out);
                }
            }
            return;
        }
        "new_expression" => {
            if let Some(ctor) = node.child_by_field_name("constructor") {
                let name = node_text(content, ctor).trim();
                let short = name.rsplit('.').next().unwrap_or(name);
                if !is_noise_name(short) {
                    out.push(RawEdge {
                        source_symbol: current_symbol.map(|s| s.to_string()),
                        target: short.to_string(),
                        target_path_hint: None,
                        kind: EdgeKind::Calls,
                        line,
                    });
                }
            }
        }
        _ => {}
    }

    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_js_ts_edges(child, content, current_symbol, out);
    }
}

/// Extract symbols AND raw relationship edges (imports, calls, extends) for Rust/TS/JS.
pub fn extract_file_graph(content: &str, file_ext: &str) -> (Vec<SymbolInfo>, Vec<RawEdge>) {
    let symbols = extract_symbols(content, file_ext);
    let mut parser = tree_sitter::Parser::new();
    let language: tree_sitter::Language = match file_ext {
        "rs" => tree_sitter_rust::LANGUAGE.into(),
        "js" | "jsx" => tree_sitter_javascript::LANGUAGE.into(),
        "ts" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        _ => return (symbols, Vec::new()),
    };

    if parser.set_language(&language).is_err() {
        return (symbols, Vec::new());
    }
    let Some(tree) = parser.parse(content, None) else {
        return (symbols, Vec::new());
    };

    let mut raw_edges = Vec::new();
    let root = tree.root_node();
    match file_ext {
        "rs" => collect_rust_edges(root, content, None, &mut raw_edges),
        "ts" | "tsx" | "js" | "jsx" => collect_js_ts_edges(root, content, None, &mut raw_edges),
        _ => {}
    }
    (symbols, raw_edges)
}

fn owning_crate_src_dir(from_file: &str, files: &BTreeMap<String, FileGraphEntry>) -> PathBuf {
    let mut cur = Path::new(from_file).parent();
    while let Some(dir) = cur {
        if dir.file_name().and_then(|n| n.to_str()) == Some("src") {
            return dir.to_path_buf();
        }
        let candidate_src = dir.join("src");
        let prefix = normalize_path(&format!("{}/", candidate_src.to_string_lossy()));
        if files.keys().any(|k| k.starts_with(&prefix)) {
            return candidate_src;
        }
        cur = dir.parent();
        if cur.is_some_and(|p| p.as_os_str().is_empty()) {
            break;
        }
    }
    PathBuf::from("src")
}

fn resolve_rust_path(
    from_file: &str,
    hint: &str,
    files: &BTreeMap<String, FileGraphEntry>,
) -> Option<(String, Option<String>)> {
    let (base_dir, segments): (PathBuf, Vec<&str>) = if let Some(rest) = hint.strip_prefix("crate::")
    {
        (owning_crate_src_dir(from_file, files), rest.split("::").collect())
    } else if let Some(rest) = hint.strip_prefix("self::") {
        let dir = Path::new(from_file)
            .parent()
            .unwrap_or_else(|| Path::new("src"))
            .to_path_buf();
        (dir, rest.split("::").collect())
    } else if let Some(rest) = hint.strip_prefix("super::") {
        let mut dir = Path::new(from_file)
            .parent()
            .unwrap_or_else(|| Path::new("src"))
            .to_path_buf();
        let mut parts: Vec<&str> = rest.split("::").collect();
        // If current file is not mod.rs/lib.rs/main.rs, super:: goes up one dir
        let fname = Path::new(from_file)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        if fname != "mod.rs" && fname != "lib.rs" && fname != "main.rs" {
            dir = dir.parent().unwrap_or_else(|| Path::new("")).to_path_buf();
        }
        while parts.first() == Some(&"super") {
            parts.remove(0);
            dir = dir.parent().unwrap_or_else(|| Path::new("")).to_path_buf();
        }
        (dir, parts)
    } else {
        return None;
    };

    if segments.is_empty() {
        return None;
    }

    // Try progressively shorter prefixes as file path, treating the remainder as symbol name
    for split in (1..=segments.len()).rev() {
        let mut candidate = base_dir.clone();
        for seg in &segments[..split] {
            candidate.push(seg);
        }
        let rs_file = normalize_path(&candidate.with_extension("rs").to_string_lossy());
        if files.contains_key(&rs_file) {
            let sym = segments.get(split).map(|s| s.to_string());
            return Some((rs_file, sym));
        }
        let mod_file = normalize_path(&candidate.join("mod.rs").to_string_lossy());
        if files.contains_key(&mod_file) {
            let sym = segments.get(split).map(|s| s.to_string());
            return Some((mod_file, sym));
        }
    }
    None
}

fn resolve_js_ts_import(
    from_file: &str,
    hint: &str,
    files: &BTreeMap<String, FileGraphEntry>,
) -> Option<String> {
    let base = if let Some(rest) = hint.strip_prefix("@/") {
        PathBuf::from("src").join(rest)
    } else {
        let parent = Path::new(from_file)
            .parent()
            .unwrap_or_else(|| Path::new(""));
        parent.join(hint)
    };

    // Normalize `.` and `..` segments cleanly
    let mut parts: Vec<String> = Vec::new();
    for comp in base.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                parts.pop();
            }
            std::path::Component::Normal(s) => {
                parts.push(s.to_string_lossy().to_string());
            }
            _ => {}
        }
    }
    let joined = parts.join("/");
    let candidates = [
        joined.clone(),
        format!("{}.ts", joined),
        format!("{}.tsx", joined),
        format!("{}.js", joined),
        format!("{}.jsx", joined),
        format!("{}/index.ts", joined),
        format!("{}/index.tsx", joined),
        format!("{}/index.js", joined),
        format!("{}/index.jsx", joined),
    ];
    for c in candidates {
        let norm = normalize_path(&c);
        if files.contains_key(&norm) {
            return Some(norm);
        }
    }
    // TypeScript ESM imports often end with `.js` while source is `.ts`
    if let Some(stem) = joined.strip_suffix(".js") {
        for ext in [".ts", ".tsx"] {
            let norm = normalize_path(&format!("{}{}", stem, ext));
            if files.contains_key(&norm) {
                return Some(norm);
            }
        }
    }
    None
}

pub fn resolve_all_edges(files: &BTreeMap<String, FileGraphEntry>) -> Vec<ResolvedEdge> {
    let mut symbols_by_name: HashMap<&str, Vec<(&str, &str)>> = HashMap::new();
    for (file_path, entry) in files {
        for sym in &entry.symbols {
            symbols_by_name
                .entry(sym.name.as_str())
                .or_default()
                .push((file_path.as_str(), sym.name.as_str()));
        }
    }

    let mut resolved = Vec::new();
    let mut seen: HashSet<(String, Option<String>, String, Option<String>, EdgeKind)> =
        HashSet::new();

    for (from_file, entry) in files {
        let mut imported_files: HashSet<String> = HashSet::new();

        // First pass: resolve Imports so Calls/Extends can prefer imported targets
        for raw in &entry.raw_edges {
            if raw.kind != EdgeKind::Imports {
                continue;
            }
            let Some(hint) = raw.target_path_hint.as_deref() else {
                continue;
            };
            let target_opt = if entry.ext == "rs" {
                resolve_rust_path(from_file, hint, files)
            } else {
                resolve_js_ts_import(from_file, hint, files).map(|f| (f, None))
            };
            if let Some((to_file, to_symbol)) = target_opt {
                imported_files.insert(to_file.clone());
                let dirty = entry.dirty || files.get(&to_file).is_some_and(|e| e.dirty);
                let key = (
                    from_file.clone(),
                    raw.source_symbol.clone(),
                    to_file.clone(),
                    to_symbol.clone(),
                    EdgeKind::Imports,
                );
                if seen.insert(key) {
                    resolved.push(ResolvedEdge {
                        from_file: from_file.clone(),
                        from_symbol: raw.source_symbol.clone(),
                        to_file,
                        to_symbol,
                        kind: EdgeKind::Imports,
                        resolution: Resolution::Exact,
                        line: raw.line,
                        dirty,
                    });
                }
            }
        }

        // Second pass: resolve Calls / Extends / References
        let local_syms: HashSet<&str> = entry.symbols.iter().map(|s| s.name.as_str()).collect();
        for raw in &entry.raw_edges {
            if raw.kind == EdgeKind::Imports {
                continue;
            }
            let target_opt: Option<(String, Option<String>, Resolution)> = if entry.ext == "rs"
                && let Some(hint) = raw.target_path_hint.as_deref()
                && let Some((tf, ts)) = resolve_rust_path(from_file, hint, files)
            {
                Some((tf, ts.or_else(|| Some(raw.target.clone())), Resolution::Exact))
            } else if local_syms.contains(raw.target.as_str()) {
                // Skip trivial self-recursion inside same symbol
                if raw.source_symbol.as_deref() == Some(raw.target.as_str()) {
                    None
                } else {
                    Some((
                        from_file.clone(),
                        Some(raw.target.clone()),
                        Resolution::Exact,
                    ))
                }
            } else if let Some(cands) = symbols_by_name.get(raw.target.as_str()) {
                let imported_matches: Vec<&(&str, &str)> = cands
                    .iter()
                    .filter(|(f, _)| imported_files.contains(*f))
                    .collect();
                if imported_matches.len() == 1 {
                    Some((
                        imported_matches[0].0.to_string(),
                        Some(imported_matches[0].1.to_string()),
                        Resolution::Exact,
                    ))
                } else if cands.len() == 1 {
                    Some((
                        cands[0].0.to_string(),
                        Some(cands[0].1.to_string()),
                        Resolution::Heuristic,
                    ))
                } else {
                    None
                }
            } else {
                None
            };

            if let Some((to_file, to_symbol, resolution)) = target_opt {
                let dirty = entry.dirty || files.get(&to_file).is_some_and(|e| e.dirty);
                let key = (
                    from_file.clone(),
                    raw.source_symbol.clone(),
                    to_file.clone(),
                    to_symbol.clone(),
                    raw.kind,
                );
                if seen.insert(key) {
                    resolved.push(ResolvedEdge {
                        from_file: from_file.clone(),
                        from_symbol: raw.source_symbol.clone(),
                        to_file,
                        to_symbol,
                        kind: raw.kind,
                        resolution,
                        line: raw.line,
                        dirty,
                    });
                }
            }
        }
    }

    resolved
}

fn collect_git_dirty_files(root: &Path) -> HashSet<String> {
    let mut dirty = HashSet::new();
    if !root.join(".git").exists() {
        return dirty;
    }
    let output = std::process::Command::new("git")
        .args(["status", "--porcelain", "-u"])
        .current_dir(root)
        .output();
    if let Ok(out) = output
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            if line.len() < 4 {
                continue;
            }
            let path_part = line[3..].trim();
            // Handle renames: `old -> new`
            let final_path = path_part.rsplit(" -> ").next().unwrap_or(path_part).trim();
            let norm = normalize_path(final_path.trim_matches('"'));
            let ext = Path::new(&norm)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("");
            if is_graph_supported_ext(ext) {
                dirty.insert(norm);
            }
        }
    }
    dirty
}

fn detect_signature_changes(
    file: &str,
    old_symbols: &[SymbolInfo],
    new_symbols: &[SymbolInfo],
) -> Vec<SignatureChange> {
    let old_map: HashMap<&str, &str> = old_symbols
        .iter()
        .filter_map(|s| s.signature.as_deref().map(|sig| (s.name.as_str(), sig)))
        .collect();
    let mut changes = Vec::new();
    for sym in new_symbols {
        if let (Some(old_sig), Some(new_sig)) = (
            old_map.get(sym.name.as_str()),
            sym.signature.as_deref(),
        ) && *old_sig != new_sig
        {
            changes.push(SignatureChange {
                file: file.to_string(),
                symbol: sym.name.clone(),
                old_signature: (*old_sig).to_string(),
                new_signature: new_sig.to_string(),
            });
        }
    }
    changes
}

fn graph_path(local_base: &Path) -> PathBuf {
    local_base.join("knowledge").join(GRAPH_FILE_NAME)
}

pub fn load_graph(local_base: &Path) -> Option<GraphIndex> {
    let path = graph_path(local_base);
    let raw = fs::read_to_string(path).ok()?;
    let idx: GraphIndex = serde_json::from_str(&raw).ok()?;
    if idx.version == GRAPH_VERSION {
        Some(idx)
    } else {
        None
    }
}

/// Persist graph index atomically (write temp file + rename) to prevent partial writes.
pub fn save_graph(local_base: &Path, graph: &GraphIndex) {
    let dir = local_base.join("knowledge");
    let _ = fs::create_dir_all(&dir);
    let target = dir.join(GRAPH_FILE_NAME);
    let tmp = dir.join(format!("{}.tmp.{}", GRAPH_FILE_NAME, std::process::id()));
    if let Ok(serialized) = serde_json::to_string(graph)
        && fs::write(&tmp, serialized).is_ok()
    {
        let _ = fs::rename(&tmp, &target);
    }
}

fn is_graph_excluded_path(rel_str: &str) -> bool {
    let file_name = Path::new(rel_str)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    file_name.ends_with(".min.js")
        || file_name.ends_with(".bundle.js")
        || file_name.ends_with(".gen.ts")
        || rel_str.contains("/android/")
        || rel_str.contains("/ios/")
        || rel_str.contains("/assets/")
}

/// Incrementally refresh the code graph, detecting human edits, newly created files,
/// and deleted files without re-parsing unchanged files.
pub fn refresh_graph(
    root: &Path,
    local_base: &Path,
    force_full: bool,
) -> (GraphIndex, RefreshStats) {
    let start = Instant::now();
    let mut stats = RefreshStats::default();

    if find_project_root(root).is_none() {
        return (GraphIndex::default(), stats);
    }

    let mut graph = if force_full {
        stats.full_scan = true;
        GraphIndex::default()
    } else if let Some(existing) = load_graph(local_base) {
        existing
    } else {
        stats.full_scan = true;
        GraphIndex::default()
    };

    let dirty_set = collect_git_dirty_files(root);
    stats.dirty_files = dirty_set.len();

    // Collect current supported source files on disk
    let mut disk_files: BTreeSet<String> = BTreeSet::new();
    let walker = ignore::WalkBuilder::new(root)
        .hidden(true)
        .max_depth(Some(MAX_SCAN_DEPTH))
        .filter_entry(|entry| !is_scan_excluded(entry.path()))
        .build();

    let mut scanned = 0usize;
    for entry in walker.flatten() {
        if scanned >= MAX_SCAN_FILES {
            break;
        }
        let path = entry.path();
        if !path.is_file() || is_scan_excluded(path) {
            continue;
        }
        let Ok(meta) = fs::metadata(path) else {
            continue;
        };
        if meta.len() > MAX_SCAN_FILE_BYTES {
            continue;
        }
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if !is_graph_supported_ext(ext) {
            continue;
        }
        let rel = path.strip_prefix(root).unwrap_or(path);
        let rel_str = normalize_path(&rel.to_string_lossy());
        if is_graph_excluded_path(&rel_str) {
            continue;
        }
        scanned += 1;
        disk_files.insert(rel_str);
    }

    // 1. Prune deleted files
    let deleted: Vec<String> = graph
        .files
        .keys()
        .filter(|k| !disk_files.contains(*k))
        .cloned()
        .collect();
    for del in &deleted {
        graph.files.remove(del);
    }
    stats.deleted_files = deleted.len();

    // 2. Check added / modified / dirty files
    let mut dirty_flag_changed = false;
    for rel_str in &disk_files {
        let full_path = root.join(rel_str);
        let Ok(meta) = fs::metadata(&full_path) else {
            continue;
        };
        let cur_mtime = file_mtime_secs(&full_path).unwrap_or(0);
        let cur_size = meta.len();
        let is_dirty = dirty_set.contains(rel_str);

        if let Some(existing) = graph.files.get_mut(rel_str) {
            if existing.dirty != is_dirty {
                existing.dirty = is_dirty;
                dirty_flag_changed = true;
            }
            if !force_full
                && !is_dirty
                && existing.mtime_secs == cur_mtime
                && existing.size == cur_size
            {
                stats.unchanged_files += 1;
                continue;
            }
            let Ok(content) = fs::read_to_string(&full_path) else {
                continue;
            };
            let cur_hash = fnv1a_hex(content.as_bytes());
            if !force_full && existing.hash == cur_hash {
                existing.mtime_secs = cur_mtime;
                existing.size = cur_size;
                stats.unchanged_files += 1;
                continue;
            }

            let ext = existing.ext.clone();
            let (symbols, raw_edges) = extract_file_graph(&content, &ext);
            let sig_changes = detect_signature_changes(rel_str, &existing.symbols, &symbols);
            stats.signature_changes.extend(sig_changes);

            existing.hash = cur_hash;
            existing.mtime_secs = cur_mtime;
            existing.size = cur_size;
            existing.symbols = symbols;
            existing.raw_edges = raw_edges;
            existing.dirty = is_dirty;
            stats.reindexed_files += 1;
        } else {
            let Ok(content) = fs::read_to_string(&full_path) else {
                continue;
            };
            let ext = Path::new(rel_str)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_string();
            let (symbols, raw_edges) = extract_file_graph(&content, &ext);
            let entry = FileGraphEntry {
                path: rel_str.clone(),
                ext,
                hash: fnv1a_hex(content.as_bytes()),
                mtime_secs: cur_mtime,
                size: cur_size,
                layer: classify_layer(rel_str).to_string(),
                symbols,
                raw_edges,
                dirty: is_dirty,
            };
            graph.files.insert(rel_str.clone(), entry);
            stats.added_files += 1;
        }
    }

    let changed = stats.full_scan
        || stats.reindexed_files > 0
        || stats.added_files > 0
        || stats.deleted_files > 0
        || dirty_flag_changed;

    if changed {
        graph.edges = resolve_all_edges(&graph.files);
        graph.last_updated = chrono::Utc::now().to_rfc3339();
        if local_base.exists() {
            save_graph(local_base, &graph);
        }
    }

    stats.elapsed_ms = start.elapsed().as_millis();
    (graph, stats)
}

fn format_node_label(file: &str, symbol: Option<&str>) -> String {
    match symbol {
        Some(s) if !s.is_empty() => format!("{}::{}", file, s),
        _ => file.to_string(),
    }
}

/// Find coupled files (direct callers + callees + imports) for a given path using the graph.
pub fn coupled_files_for_path(graph: &GraphIndex, rel_path: &str, limit: usize) -> Vec<String> {
    let norm = normalize_path(rel_path);
    let mut related: BTreeMap<String, usize> = BTreeMap::new();
    for e in &graph.edges {
        if e.from_file == norm && e.to_file != norm {
            *related.entry(e.to_file.clone()).or_default() += match e.kind {
                EdgeKind::Calls => 3,
                EdgeKind::Extends => 3,
                EdgeKind::Imports => 2,
                EdgeKind::References => 1,
            };
        } else if e.to_file == norm && e.from_file != norm {
            *related.entry(e.from_file.clone()).or_default() += match e.kind {
                EdgeKind::Calls => 3,
                EdgeKind::Extends => 3,
                EdgeKind::Imports => 2,
                EdgeKind::References => 1,
            };
        }
    }
    let mut ranked: Vec<(String, usize)> = related.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked
        .into_iter()
        .take(limit)
        .map(|(p, _)| p)
        .collect()
}

/// One-shot code graph + memory exploration (similar to spannercg_explore, plus local freshness & memory links).
pub fn explore(
    root: &Path,
    local_base: &Path,
    query: &str,
    depth: usize,
    direction: ExploreDirection,
    include_tests: bool,
) -> ExploreResult {
    let (graph, freshness) = refresh_graph(root, local_base, false);
    let q_trim = query.trim();
    let q_lower = q_trim.to_lowercase();
    let q_tokens = tokenize(q_trim);

    // 1. Score matching seed symbols
    let exact_file_hit = graph
        .files
        .keys()
        .any(|p| p.to_lowercase() == q_lower);
    let mut scored_seeds: Vec<(i32, ExploreSeed)> = Vec::new();
    for entry in graph.files.values() {
        let path_lower = entry.path.to_lowercase();
        if exact_file_hit {
            if path_lower == q_lower {
                for sym in &entry.symbols {
                    scored_seeds.push((
                        100,
                        ExploreSeed {
                            file: entry.path.clone(),
                            symbol: sym.name.clone(),
                            kind: sym.kind.clone(),
                            layer: entry.layer.clone(),
                            line: sym.line,
                            end_line: sym.end_line,
                            signature: sym.signature.clone(),
                            doc: sym.doc.clone(),
                            dirty: entry.dirty,
                        },
                    ));
                }
            }
            continue;
        }
        if path_lower == q_lower || path_lower.ends_with(&q_lower) {
            for sym in &entry.symbols {
                scored_seeds.push((
                    90,
                    ExploreSeed {
                        file: entry.path.clone(),
                        symbol: sym.name.clone(),
                        kind: sym.kind.clone(),
                        layer: entry.layer.clone(),
                        line: sym.line,
                        end_line: sym.end_line,
                        signature: sym.signature.clone(),
                        doc: sym.doc.clone(),
                        dirty: entry.dirty,
                    },
                ));
            }
            continue;
        }
        for sym in &entry.symbols {
            let name_lower = sym.name.to_lowercase();
            let scoped = format!("{}::{}", path_lower, name_lower);
            let mut score = 0;
            if scoped == q_lower || name_lower == q_lower {
                score += 100;
            } else if name_lower.starts_with(&q_lower) {
                score += 65;
            } else if name_lower.contains(&q_lower) {
                score += 45;
            }
            for t in &q_tokens {
                if name_lower.contains(t) {
                    score += 15;
                }
                if path_lower.contains(t) {
                    score += 8;
                }
            }
            if score > 0 {
                scored_seeds.push((
                    score,
                    ExploreSeed {
                        file: entry.path.clone(),
                        symbol: sym.name.clone(),
                        kind: sym.kind.clone(),
                        layer: entry.layer.clone(),
                        line: sym.line,
                        end_line: sym.end_line,
                        signature: sym.signature.clone(),
                        doc: sym.doc.clone(),
                        dirty: entry.dirty,
                    },
                ));
            }
        }
    }

    scored_seeds.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.file.cmp(&b.1.file))
            .then_with(|| a.1.line.cmp(&b.1.line))
    });
    let seeds: Vec<ExploreSeed> = scored_seeds.into_iter().take(5).map(|(_, s)| s).collect();

    // 2. Build adjacency indices
    let mut incoming: HashMap<(&str, Option<&str>), Vec<&ResolvedEdge>> = HashMap::new();
    let mut incoming_file: HashMap<&str, Vec<&ResolvedEdge>> = HashMap::new();
    let mut outgoing: HashMap<(&str, Option<&str>), Vec<&ResolvedEdge>> = HashMap::new();
    let mut outgoing_file: HashMap<&str, Vec<&ResolvedEdge>> = HashMap::new();

    for e in &graph.edges {
        incoming
            .entry((e.to_file.as_str(), e.to_symbol.as_deref()))
            .or_default()
            .push(e);
        incoming_file.entry(e.to_file.as_str()).or_default().push(e);
        outgoing
            .entry((e.from_file.as_str(), e.from_symbol.as_deref()))
            .or_default()
            .push(e);
        outgoing_file
            .entry(e.from_file.as_str())
            .or_default()
            .push(e);
    }

    let max_depth = depth.clamp(1, 5);
    let mut callers = Vec::new();
    let mut callees = Vec::new();
    let mut impacted_tests: BTreeSet<String> = BTreeSet::new();
    let mut coupled_files_set: BTreeSet<String> = BTreeSet::new();

    for s in &seeds {
        coupled_files_set.insert(s.file.clone());
    }

    // BFS callers (incoming)
    if matches!(direction, ExploreDirection::Callers | ExploreDirection::Both) {
        let mut queue: VecDeque<(String, Option<String>, usize)> = VecDeque::new();
        let mut visited: HashSet<(String, Option<String>)> = HashSet::new();
        for s in &seeds {
            queue.push_back((s.file.clone(), Some(s.symbol.clone()), 0));
            visited.insert((s.file.clone(), Some(s.symbol.clone())));
        }
        while let Some((cur_file, cur_sym, d)) = queue.pop_front() {
            if d >= max_depth {
                continue;
            }
            let mut edges_to_walk: Vec<&ResolvedEdge> = Vec::new();
            if let Some(es) = incoming.get(&(cur_file.as_str(), cur_sym.as_deref())) {
                edges_to_walk.extend(es.iter().copied());
            }
            if d == 0
                && let Some(es) = incoming_file.get(cur_file.as_str())
            {
                for e in es {
                    if e.kind == EdgeKind::Imports
                        && (e.to_symbol.is_none()
                            || e.to_symbol.as_deref() == cur_sym.as_deref())
                    {
                        edges_to_walk.push(e);
                    }
                }
            }
            for e in edges_to_walk {
                if !include_tests && is_test_file(&e.from_file) {
                    impacted_tests.insert(e.from_file.clone());
                    continue;
                }
                if is_test_file(&e.from_file) {
                    impacted_tests.insert(e.from_file.clone());
                }
                coupled_files_set.insert(e.from_file.clone());
                callers.push(ExploreHop {
                    depth: d + 1,
                    from: format_node_label(&e.from_file, e.from_symbol.as_deref()),
                    to: format_node_label(&e.to_file, e.to_symbol.as_deref()),
                    kind: e.kind,
                    resolution: e.resolution,
                    line: e.line,
                    dirty: e.dirty,
                });
                let next_key = (e.from_file.clone(), e.from_symbol.clone());
                if visited.insert(next_key.clone()) {
                    queue.push_back((next_key.0, next_key.1, d + 1));
                }
            }
        }
    }

    // BFS callees (outgoing)
    if matches!(direction, ExploreDirection::Callees | ExploreDirection::Both) {
        let mut queue: VecDeque<(String, Option<String>, usize)> = VecDeque::new();
        let mut visited: HashSet<(String, Option<String>)> = HashSet::new();
        for s in &seeds {
            queue.push_back((s.file.clone(), Some(s.symbol.clone()), 0));
            visited.insert((s.file.clone(), Some(s.symbol.clone())));
        }
        while let Some((cur_file, cur_sym, d)) = queue.pop_front() {
            if d >= max_depth {
                continue;
            }
            let mut edges_to_walk: Vec<&ResolvedEdge> = Vec::new();
            if let Some(es) = outgoing.get(&(cur_file.as_str(), cur_sym.as_deref())) {
                edges_to_walk.extend(es.iter().copied());
            }
            if d == 0
                && let Some(es) = outgoing_file.get(cur_file.as_str())
            {
                for e in es {
                    if e.kind == EdgeKind::Imports
                        && (e.from_symbol.is_none()
                            || e.from_symbol.as_deref() == cur_sym.as_deref())
                    {
                        edges_to_walk.push(e);
                    }
                }
            }
            for e in edges_to_walk {
                coupled_files_set.insert(e.to_file.clone());
                callees.push(ExploreHop {
                    depth: d + 1,
                    from: format_node_label(&e.from_file, e.from_symbol.as_deref()),
                    to: format_node_label(&e.to_file, e.to_symbol.as_deref()),
                    kind: e.kind,
                    resolution: e.resolution,
                    line: e.line,
                    dirty: e.dirty,
                });
                let next_key = (e.to_file.clone(), e.to_symbol.clone());
                if visited.insert(next_key.clone()) {
                    queue.push_back((next_key.0, next_key.1, d + 1));
                }
            }
        }
    }

    // Dedup hops while preserving depth order
    callers.sort_by_key(|h| (h.depth, h.from.clone(), h.to.clone()));
    callers.dedup_by(|a, b| a.from == b.from && a.to == b.to && a.kind == b.kind);
    callees.sort_by_key(|h| (h.depth, h.from.clone(), h.to.clone()));
    callees.dedup_by(|a, b| a.from == b.from && a.to == b.to && a.kind == b.kind);

    // 3. Join linked OKF memory docs for seed/coupled files
    let docs = get_memory_docs(local_base);
    let mut memory_links = Vec::new();
    let mut seen_mem: HashSet<(String, String)> = HashSet::new();
    for file in coupled_files_set.iter().take(12) {
        for r in find_references(&docs, file) {
            if seen_mem.insert((file.clone(), r.doc_filename.clone())) {
                memory_links.push(ExploreMemoryLink {
                    file: file.clone(),
                    title: r.title,
                    doc_file: r.doc_filename,
                    snippet: r.snippet,
                });
            }
        }
    }

    let sig_changes = freshness
        .signature_changes
        .iter()
        .filter(|sc| coupled_files_set.contains(&sc.file))
        .cloned()
        .collect();

    ExploreResult {
        query: q_trim.to_string(),
        freshness,
        seeds,
        callers,
        callees,
        impacted_tests: impacted_tests.into_iter().collect(),
        coupled_files: coupled_files_set.into_iter().collect(),
        memory_links,
        signature_changes: sig_changes,
    }
}

pub fn format_explore_result(result: &ExploreResult, budget_tokens: usize) -> String {
    let char_budget = budget_tokens.saturating_mul(4).max(400);
    let mut out = String::new();

    let f = &result.freshness;
    let mode = if f.full_scan {
        "full-scan"
    } else if f.reindexed_files + f.added_files + f.deleted_files > 0 {
        "incremental"
    } else {
        "cached"
    };
    out.push_str(&format!(
        "=== Heald Explore: '{}' [index: {} | +{} ~{} -{} dirty:{} | {}ms] ===\n",
        result.query,
        mode,
        f.added_files,
        f.reindexed_files,
        f.deleted_files,
        f.dirty_files,
        f.elapsed_ms
    ));

    if result.seeds.is_empty() {
        out.push_str("No matching symbols or files found in code graph.\n");
        return out;
    }

    out.push_str("\nDefinitions:\n");
    for s in &result.seeds {
        let range = match s.end_line {
            Some(end) => format!("L{}-L{}", s.line, end),
            None => format!("L{}", s.line),
        };
        let dirty_tag = if s.dirty { " [DIRTY]" } else { "" };
        out.push_str(&format!(
            "- `{}:{}` `{}` [{}] ({}){}\n",
            s.file, range, s.symbol, s.kind, s.layer, dirty_tag
        ));
        if let Some(sig) = &s.signature {
            out.push_str(&format!("  sig: `{}`\n", sig));
        }
        if let Some(doc) = &s.doc {
            out.push_str(&format!("  doc: {}\n", doc));
        }
    }

    if !result.signature_changes.is_empty() {
        out.push_str("\nSignature Drift Warnings:\n");
        for sc in &result.signature_changes {
            out.push_str(&format!(
                "- `{}` `{}`: `{}` -> `{}`\n",
                sc.file, sc.symbol, sc.old_signature, sc.new_signature
            ));
        }
    }

    if !result.callers.is_empty() && out.len() < char_budget {
        out.push_str(&format!("\nCallers / Dependents ({}):\n", result.callers.len()));
        for h in result.callers.iter().take(20) {
            if out.len() >= char_budget {
                out.push_str("  ... (truncated to budget)\n");
                break;
            }
            let res_tag = if h.resolution == Resolution::Exact {
                ""
            } else {
                " ~"
            };
            let dirty_tag = if h.dirty { " [DIRTY]" } else { "" };
            out.push_str(&format!(
                "  [d{}] {} --({})--> {} (L{}){}{}\n",
                h.depth, h.from, h.kind, h.to, h.line, res_tag, dirty_tag
            ));
        }
    }

    if !result.callees.is_empty() && out.len() < char_budget {
        out.push_str(&format!("\nCallees / Dependencies ({}):\n", result.callees.len()));
        for h in result.callees.iter().take(20) {
            if out.len() >= char_budget {
                out.push_str("  ... (truncated to budget)\n");
                break;
            }
            let res_tag = if h.resolution == Resolution::Exact {
                ""
            } else {
                " ~"
            };
            let dirty_tag = if h.dirty { " [DIRTY]" } else { "" };
            out.push_str(&format!(
                "  [d{}] {} --({})--> {} (L{}){}{}\n",
                h.depth, h.from, h.kind, h.to, h.line, res_tag, dirty_tag
            ));
        }
    }

    if !result.impacted_tests.is_empty() && out.len() < char_budget {
        out.push_str(&format!(
            "\nImpacted Tests ({}): {}\n",
            result.impacted_tests.len(),
            result.impacted_tests.join(", ")
        ));
    }

    if !result.memory_links.is_empty() && out.len() < char_budget {
        out.push_str(&format!("\nLinked Memory Decisions ({}):\n", result.memory_links.len()));
        for ml in result.memory_links.iter().take(8) {
            if out.len() >= char_budget {
                break;
            }
            out.push_str(&format!(
                "- `{}` -> {} ({})\n",
                ml.file, ml.title, ml.doc_file
            ));
        }
    }

    out
}

#[derive(clap::Subcommand, Clone, Debug)]
pub enum GraphCommands {
    /// Incrementally sync the local code graph (detects human edits, additions, deletions)
    Sync {
        #[arg(long)]
        full: bool,
        #[arg(long)]
        json: bool,
    },
    /// Show code graph statistics (nodes, edges, edge kinds, dirty files)
    Stats {
        #[arg(long)]
        json: bool,
    },
}

pub fn run_graph_cmd(cmd: &GraphCommands) {
    let root = std::env::current_dir().unwrap_or_default();
    let local_base = root.join(".heald");
    if !local_base.exists() {
        crate::cmd::init::run(false);
    }
    match cmd {
        GraphCommands::Sync { full, json } => {
            let (graph, stats) = refresh_graph(&root, &local_base, *full);
            if *json {
                let payload = serde_json::json!({
                    "files": graph.files.len(),
                    "symbols": graph.files.values().map(|f| f.symbols.len()).sum::<usize>(),
                    "edges": graph.edges.len(),
                    "stats": stats,
                });
                println!("{}", serde_json::to_string_pretty(&payload).unwrap());
                return;
            }
            println!(
                "Synced code graph ({} files, {} symbols, {} edges) in {}ms [{} | +{} ~{} -{} unchanged:{} dirty:{}]",
                graph.files.len(),
                graph.files.values().map(|f| f.symbols.len()).sum::<usize>(),
                graph.edges.len(),
                stats.elapsed_ms,
                if stats.full_scan {
                    "full"
                } else {
                    "incremental"
                },
                stats.added_files,
                stats.reindexed_files,
                stats.deleted_files,
                stats.unchanged_files,
                stats.dirty_files
            );
            for sc in &stats.signature_changes {
                println!(
                    "  [DRIFT] `{}` `{}`: `{}` -> `{}`",
                    sc.file, sc.symbol, sc.old_signature, sc.new_signature
                );
            }
        }
        GraphCommands::Stats { json } => {
            let (graph, stats) = refresh_graph(&root, &local_base, false);
            let mut by_kind: BTreeMap<String, usize> = BTreeMap::new();
            let mut exact = 0usize;
            let mut heuristic = 0usize;
            let mut dirty_edges = 0usize;
            for e in &graph.edges {
                *by_kind.entry(e.kind.to_string()).or_default() += 1;
                if e.resolution == Resolution::Exact {
                    exact += 1;
                } else {
                    heuristic += 1;
                }
                if e.dirty {
                    dirty_edges += 1;
                }
            }
            let total_symbols: usize = graph.files.values().map(|f| f.symbols.len()).sum();
            let dirty_files = graph.files.values().filter(|f| f.dirty).count();
            if *json {
                let payload = serde_json::json!({
                    "files": graph.files.len(),
                    "symbols": total_symbols,
                    "edges": graph.edges.len(),
                    "exact_edges": exact,
                    "heuristic_edges": heuristic,
                    "dirty_files": dirty_files,
                    "dirty_edges": dirty_edges,
                    "edges_by_kind": by_kind,
                    "refresh": stats,
                });
                println!("{}", serde_json::to_string_pretty(&payload).unwrap());
                return;
            }
            println!("=== Heald Code Graph Stats ===");
            println!("Files indexed:  {} ({} dirty)", graph.files.len(), dirty_files);
            println!("Symbols:        {}", total_symbols);
            println!(
                "Edges:          {} (exact: {}, heuristic: {}, dirty: {})",
                graph.edges.len(),
                exact,
                heuristic,
                dirty_edges
            );
            for (k, v) in by_kind {
                println!("  - {}: {}", k, v);
            }
            println!("Last refresh:   {}ms", stats.elapsed_ms);
        }
    }
}

pub fn run_explore_cmd(
    query: &str,
    depth: usize,
    budget: usize,
    direction: &str,
    include_tests: bool,
    json: bool,
) {
    let root = std::env::current_dir().unwrap_or_default();
    let local_base = root.join(".heald");
    let dir = ExploreDirection::parse(direction);
    let result = explore(&root, &local_base, query, depth, dir, include_tests);
    if json {
        println!("{}", serde_json::to_string_pretty(&result).unwrap());
    } else {
        print!("{}", format_explore_result(&result, budget));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        std::env::temp_dir().join(format!("{}-{}-{}", prefix, std::process::id(), nanos))
    }

    #[test]
    fn test_extract_rust_edges() {
        let code = r#"
            use crate::db::{save_user, User};
            mod helper;

            pub trait Service {
                fn handle(&self);
            }

            pub struct Api;

            impl Service for Api {
                fn handle(&self) {
                    save_user();
                    crate::audit::log_event();
                }
            }
        "#;
        let (syms, edges) = extract_file_graph(code, "rs");
        assert!(syms.iter().any(|s| s.name == "handle"));
        assert!(
            edges
                .iter()
                .any(|e| e.kind == EdgeKind::Imports && e.target == "save_user")
        );
        assert!(
            edges
                .iter()
                .any(|e| e.kind == EdgeKind::Imports && e.target == "helper")
        );
        assert!(
            edges
                .iter()
                .any(|e| e.kind == EdgeKind::Extends && e.target == "Service")
        );
        assert!(
            edges
                .iter()
                .any(|e| e.kind == EdgeKind::Calls && e.target == "save_user" && e.source_symbol.as_deref() == Some("handle"))
        );
        assert!(
            edges
                .iter()
                .any(|e| e.kind == EdgeKind::Calls && e.target == "log_event" && e.target_path_hint.as_deref() == Some("crate::audit::log_event"))
        );
    }

    #[test]
    fn test_extract_ts_js_edges() {
        let ts_code = r#"
            import { verifyToken } from "./auth";
            const utils = require("./utils");

            export class AdminService extends BaseService {
                run() {
                    verifyToken("abc");
                    return new TokenCache();
                }
            }

            export const handler = () => {
                utils.formatOutput();
            };
        "#;
        let (_, edges) = extract_file_graph(ts_code, "ts");
        assert!(
            edges
                .iter()
                .any(|e| e.kind == EdgeKind::Imports && e.target == "./auth")
        );
        assert!(
            edges
                .iter()
                .any(|e| e.kind == EdgeKind::Imports && e.target == "./utils")
        );
        assert!(
            edges
                .iter()
                .any(|e| e.kind == EdgeKind::Extends && e.target == "BaseService")
        );
        assert!(
            edges
                .iter()
                .any(|e| e.kind == EdgeKind::Calls && e.target == "verifyToken" && e.source_symbol.as_deref() == Some("run"))
        );
        assert!(
            edges
                .iter()
                .any(|e| e.kind == EdgeKind::Calls && e.target == "TokenCache" && e.source_symbol.as_deref() == Some("run"))
        );
        assert!(
            edges
                .iter()
                .any(|e| e.kind == EdgeKind::Calls && e.target == "formatOutput" && e.source_symbol.as_deref() == Some("handler"))
        );
    }

    #[test]
    fn test_incremental_refresh_handles_human_edits_add_delete_and_sig_drift() {
        let root = unique_temp_dir("heald-graph-inc");
        let src = root.join("src");
        let heald = root.join(".heald");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(heald.join("memory")).unwrap();
        fs::write(root.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
        fs::write(
            src.join("auth.rs"),
            "pub fn check_token(tok: &str) -> bool { !tok.is_empty() }\n",
        )
        .unwrap();
        fs::write(
            src.join("main.rs"),
            "use crate::auth::check_token;\npub fn run_app() { check_token(\"x\"); }\n",
        )
        .unwrap();
        fs::write(
            heald.join("memory/auth-decision.md"),
            "---\ntype: decision\ntitle: \"Token Validation\"\ntimestamp: 2026-01-01T00:00:00Z\n---\nKeep validation inside src/auth.rs.\n",
        )
        .unwrap();

        // 1. Initial full scan
        let (g1, s1) = refresh_graph(&root, &heald, false);
        assert!(s1.full_scan);
        assert_eq!(g1.files.len(), 2);
        assert!(
            g1.edges
                .iter()
                .any(|e| e.from_file == "src/main.rs" && e.to_file == "src/auth.rs" && e.kind == EdgeKind::Calls)
        );

        // 2. Immediate second refresh should do zero re-parses
        let (_, s2) = refresh_graph(&root, &heald, false);
        assert!(!s2.full_scan);
        assert_eq!(s2.reindexed_files, 0);
        assert_eq!(s2.added_files, 0);
        assert_eq!(s2.deleted_files, 0);
        assert_eq!(s2.unchanged_files, 2);

        // 3. Simulate a human editing src/auth.rs (changing signature) + adding a test file
        fs::write(
            src.join("auth.rs"),
            "pub fn check_token(tok: &str, strict: bool) -> bool { !tok.is_empty() && strict }\n",
        )
        .unwrap();
        fs::write(
            src.join("auth_test.rs"),
            "use crate::auth::check_token;\npub fn test_check() { check_token(\"a\", true); }\n",
        )
        .unwrap();

        let (g3, s3) = refresh_graph(&root, &heald, false);
        assert!(!s3.full_scan);
        assert_eq!(s3.reindexed_files, 1);
        assert_eq!(s3.added_files, 1);
        assert_eq!(s3.unchanged_files, 1);
        assert_eq!(s3.signature_changes.len(), 1);
        assert_eq!(s3.signature_changes[0].symbol, "check_token");
        assert_eq!(g3.files.len(), 3);

        // 4. Explore should show caller (src/main.rs), impacted test (src/auth_test.rs), and memory link
        let res = explore(
            &root,
            &heald,
            "check_token",
            2,
            ExploreDirection::Both,
            false,
        );
        assert_eq!(res.seeds.len(), 1);
        assert!(res.callers.iter().any(|h| h.from.starts_with("src/main.rs")));
        assert!(res.impacted_tests.contains(&"src/auth_test.rs".to_string()));
        assert!(res.memory_links.iter().any(|m| m.doc_file == "auth-decision.md"));

        // 5. Delete src/auth_test.rs and verify incremental pruning
        fs::remove_file(src.join("auth_test.rs")).unwrap();
        let (g4, s4) = refresh_graph(&root, &heald, false);
        assert_eq!(s4.deleted_files, 1);
        assert_eq!(s4.reindexed_files, 0);
        assert_eq!(g4.files.len(), 2);

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn test_ts_explore_cross_file_import_and_call() {
        let root = unique_temp_dir("heald-graph-ts");
        let src = root.join("src");
        let heald = root.join(".heald");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&heald).unwrap();
        fs::write(root.join("package.json"), "{ \"name\": \"demo\" }\n").unwrap();
        fs::write(
            src.join("crypto.ts"),
            "export function hashPassword(pw: string): string { return pw; }\n",
        )
        .unwrap();
        fs::write(
            src.join("auth.ts"),
            "import { hashPassword } from './crypto';\nexport function registerUser(pw: string) { return hashPassword(pw); }\n",
        )
        .unwrap();

        let res = explore(
            &root,
            &heald,
            "hashPassword",
            2,
            ExploreDirection::Callers,
            false,
        );
        assert_eq!(res.seeds.len(), 1);
        assert!(res.callers.iter().any(|h| h.from == "src/auth.ts::registerUser" && h.resolution == Resolution::Exact));

        fs::remove_dir_all(&root).unwrap();
    }
}
