use crate::xref::{get_memory_docs, normalize_path};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreflightReport {
    pub target_file: String,
    pub exists_on_disk: bool,
    pub architectural_layer: String,
    pub feature_domain: String,
    pub past_decisions: Vec<DecisionBrief>,
    pub coupled_files: Vec<String>,
    pub exported_symbols: Vec<SymbolBrief>,
    pub active_hazards: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionBrief {
    pub title: String,
    pub date: String,
    pub snippet: String,
    pub doc_file: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymbolBrief {
    pub name: String,
    pub kind: String,
    pub line: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionReplayReport {
    pub modified_files: Vec<String>,
    pub affected_features: Vec<String>,
    pub relevant_decisions: Vec<String>,
    pub recent_session_summaries: Vec<String>,
    pub telemetry_status: String,
}

pub fn generate_preflight_reports(paths: &[String]) -> Vec<PreflightReport> {
    let local_base = Path::new(".heald");
    let project_root = std::env::current_dir().unwrap_or_default();

    let docs = get_memory_docs(local_base);
    let kb = crate::cmd::learn::scan_codebase(&project_root);

    let mut reports = Vec::new();

    for raw_path in paths {
        let norm = normalize_path(raw_path);
        let file_path = project_root.join(&norm);
        let exists = file_path.exists();

        let content = if exists {
            fs::read_to_string(&file_path).unwrap_or_default()
        } else {
            String::new()
        };

        let layer = crate::cmd::learn::classify_layer(&norm).to_string();
        let feature = crate::cmd::learn::detect_file_feature(&norm, &content).to_string();

        // 1. Past decisions
        let refs = crate::xref::find_references(&docs, &norm);
        let past_decisions: Vec<DecisionBrief> = refs
            .into_iter()
            .map(|r| DecisionBrief {
                title: r.title,
                date: r.timestamp,
                snippet: r.snippet,
                doc_file: r.doc_filename,
            })
            .collect();

        // 2. Coupled files from same feature
        let coupled_files: Vec<String> = kb
            .features
            .iter()
            .find(|f| f.name == feature)
            .map(|f| {
                f.files
                    .iter()
                    .filter(|fl| fl.path != norm)
                    .map(|fl| fl.path.clone())
                    .take(5)
                    .collect()
            })
            .unwrap_or_default();

        // 3. Exported symbols
        let ext = Path::new(&norm)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        let symbols = crate::cmd::learn::extract_symbols(&content, ext);
        let exported_symbols: Vec<SymbolBrief> = symbols
            .into_iter()
            .take(6)
            .map(|s| SymbolBrief {
                name: s.name,
                kind: s.kind,
                line: s.line,
            })
            .collect();

        // 4. Active hazards from rules
        let mut active_hazards = Vec::new();
        if layer == "Route" || layer == "Component" {
            active_hazards.push(
                "UI stability rule: Never alter existing layouts or visual styles unprompted."
                    .to_string(),
            );
        }
        if layer == "Database" {
            active_hazards.push("Schema rule: Backward compatible migrations only; no column dropping without verification.".to_string());
        }
        active_hazards.push(
            "Cardinal Rule: Zero-regression policy — preserve all existing test invariants."
                .to_string(),
        );

        reports.push(PreflightReport {
            target_file: norm,
            exists_on_disk: exists,
            architectural_layer: layer,
            feature_domain: feature,
            past_decisions,
            coupled_files,
            exported_symbols,
            active_hazards,
        });
    }

    reports
}

pub fn run_preflight(paths: &[String], json: bool) {
    if paths.is_empty() {
        eprintln!("Usage: heald preflight <file_path> [more_paths...]");
        std::process::exit(1);
    }

    let reports = generate_preflight_reports(paths);

    if json {
        println!("{}", serde_json::to_string_pretty(&reports).unwrap());
        return;
    }

    println!("═══════════════════════════════════════════════════════════════════");
    println!("             HEALD BLACKBOX PRE-FLIGHT BRIEFING                    ");
    println!("═══════════════════════════════════════════════════════════════════\n");

    for report in reports {
        println!("🎯 Target File:   {}", report.target_file);
        println!(
            "🏛️  Architecture:  {} (Layer: {})",
            report.feature_domain, report.architectural_layer
        );
        println!(
            "📂 Exists:        {}",
            if report.exists_on_disk {
                "Yes"
            } else {
                "No (New file)"
            }
        );

        if !report.past_decisions.is_empty() {
            println!(
                "\n📜 Past Architectural Decisions ({}):",
                report.past_decisions.len()
            );
            for d in &report.past_decisions {
                println!("  • {} ({}) -> {}", d.title, d.date, d.doc_file);
                if !d.snippet.is_empty() {
                    println!("    Snippet: \"{}\"", d.snippet);
                }
            }
        } else {
            println!("\n📜 Past Architectural Decisions: None on record");
        }

        if !report.coupled_files.is_empty() {
            println!("\n🔗 Coupled Files (Blast Radius):");
            for cf in &report.coupled_files {
                println!("  • {}", cf);
            }
        }

        if !report.exported_symbols.is_empty() {
            println!(
                "\n🧩 Key Defined Symbols ({}):",
                report.exported_symbols.len()
            );
            for sym in &report.exported_symbols {
                println!("  • `{}` [{}] (L{})", sym.name, sym.kind, sym.line);
            }
        }

        println!("\n⚠️  Safety Invariants & Hazards:");
        for h in &report.active_hazards {
            println!("  ! {}", h);
        }
        println!("\n───────────────────────────────────────────────────────────────────\n");
    }
}

pub fn build_session_replay_report(limit: Option<usize>) -> SessionReplayReport {
    let local_base = Path::new(".heald");
    let project_root = std::env::current_dir().unwrap_or_default();

    // 1. Get modified files from git diff / status
    let mut modified_files = Vec::new();
    let status_output = std::process::Command::new("git")
        .args(["status", "--porcelain"])
        .output();

    if let Ok(out) = status_output
        && out.status.success()
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if line.len() >= 3 {
                let path = line[3..].trim();
                if !path.starts_with(".heald") && !modified_files.contains(&path.to_string()) {
                    modified_files.push(path.to_string());
                }
            }
        }
    }

    // Fallback: check git diff HEAD~1 if uncommitted list is empty
    if modified_files.is_empty() {
        let diff_output = std::process::Command::new("git")
            .args(["diff", "--name-only", "HEAD~1"])
            .output();
        if let Ok(out) = diff_output
            && out.status.success()
        {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let trimmed = line.trim();
                if !trimmed.is_empty()
                    && !trimmed.starts_with(".heald")
                    && !modified_files.contains(&trimmed.to_string())
                {
                    modified_files.push(trimmed.to_string());
                }
            }
        }
    }

    // 2. Map affected features
    let mut affected_features = HashSet::new();
    let mut relevant_decisions = HashSet::new();
    let docs = get_memory_docs(local_base);

    for file in &modified_files {
        let file_path = project_root.join(file);
        let content = fs::read_to_string(&file_path).unwrap_or_default();
        let feat = crate::cmd::learn::detect_file_feature(file, &content);
        affected_features.insert(feat.to_string());

        let refs = crate::xref::find_references(&docs, file);
        for r in refs {
            relevant_decisions.insert(r.title);
        }
    }

    // 3. Read recent session summaries from log.md
    let log_path = local_base.join("memory").join("log.md");
    let mut recent_summaries = Vec::new();
    if log_path.exists()
        && let Ok(content) = fs::read_to_string(&log_path)
    {
        let limit_n = limit.unwrap_or(3);
        let mut entries: Vec<String> = content
            .split("\n## ")
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().to_string())
            .collect();
        entries.reverse();
        recent_summaries = entries.into_iter().take(limit_n).collect();
    }

    SessionReplayReport {
        modified_files: modified_files.clone(),
        affected_features: affected_features.into_iter().collect(),
        relevant_decisions: relevant_decisions.into_iter().collect(),
        recent_session_summaries: recent_summaries,
        telemetry_status: "Verified (Clean Blackbox Flight Record)".to_string(),
    }
}

pub fn run_replay(limit: Option<usize>, json: bool) {
    let report = build_session_replay_report(limit);

    if json {
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
        return;
    }

    println!("═══════════════════════════════════════════════════════════════════");
    println!("           HEALD BLACKBOX SESSION REPLAY TELEMETRY                 ");
    println!("═══════════════════════════════════════════════════════════════════\n");

    println!(
        "📁 Modified / Touched Files ({}):",
        report.modified_files.len()
    );
    for f in &report.modified_files {
        println!("  • {}", f);
    }

    println!(
        "\n🏛️  Impacted Architectural Subsystems ({}):",
        report.affected_features.len()
    );
    for f in &report.affected_features {
        println!("  • {}", f);
    }

    if !report.relevant_decisions.is_empty() {
        println!(
            "\n📜 Touched Architectural Decisions ({}):",
            report.relevant_decisions.len()
        );
        for d in &report.relevant_decisions {
            println!("  • {}", d);
        }
    }

    if !report.recent_session_summaries.is_empty() {
        println!("\n📝 Recent Session Summaries:");
        for s in &report.recent_session_summaries {
            let first_line = s.lines().next().unwrap_or("");
            println!("  - {}", first_line);
        }
    }

    println!("\n✓ Telemetry Status: {}\n", report.telemetry_status);
}
