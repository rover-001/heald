use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static TEST_COUNTER: AtomicUsize = AtomicUsize::new(1);

fn get_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_heald"))
}

struct TestWorkspace {
    root: PathBuf,
    home: PathBuf,
    project: PathBuf,
}

impl TestWorkspace {
    fn new(name: &str) -> Self {
        let id = TEST_COUNTER.fetch_add(1, Ordering::SeqCst);
        let root =
            std::env::temp_dir().join(format!("heald-test-{}-{}-{}", name, std::process::id(), id));
        let _ = fs::remove_dir_all(&root);
        let home = root.join("home");
        let project = root.join("project");
        fs::create_dir_all(home.join(".heald/rules")).unwrap();
        fs::create_dir_all(project.join(".heald/memory")).unwrap();
        Self {
            root,
            home,
            project,
        }
    }

    fn cmd(&self) -> Command {
        let mut c = Command::new(get_bin());
        c.current_dir(&self.project).env("HOME", &self.home);
        c
    }

    fn mem_dir(&self) -> PathBuf {
        self.project.join(".heald/memory")
    }

    fn write_mem(&self, filename: &str, content: &str) {
        fs::create_dir_all(self.mem_dir()).unwrap();
        fs::write(self.mem_dir().join(filename), content).unwrap();
    }

    fn write_src(&self, rel_path: &str, content: &str) {
        let full = self.project.join(rel_path);
        if let Some(p) = full.parent() {
            fs::create_dir_all(p).unwrap();
        }
        fs::write(full, content).unwrap();
    }

    fn init_git(&self) {
        let _ = Command::new("git")
            .args(["init"])
            .current_dir(&self.project)
            .output();
    }
}

impl Drop for TestWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn seed_sample_rust_project(ws: &TestWorkspace) {
    ws.write_src(
        "Cargo.toml",
        "[package]\nname = \"sample\"\nversion = \"0.1.0\"\n",
    );
    ws.write_src("src/main.rs", "fn main() {\n    println!(\"hello\");\n}\n");
    ws.write_src(
        "src/auth.rs",
        "/// Verify JWT token.\npub fn verify_token(tok: &str) -> bool {\n    !tok.is_empty()\n}\n",
    );
    ws.write_src(
        "src/cmd/clean.rs",
        "/// Clean memory cluster.\npub fn run_clean(dry_run: bool) -> usize {\n    let _ = dry_run;\n    0\n}\n",
    );
    ws.write_src(
        "src/cmd/map.rs",
        "pub fn run() {\n    println!(\"map\");\n}\n",
    );
    ws.write_src(
        "src/okf.rs",
        "pub struct Document {\n    pub content: String,\n}\n",
    );
}

#[test]
fn test_blame_one_file() {
    let ws = TestWorkspace::new("blame-one");
    ws.write_mem(
        "test-doc-1.md",
        "---\ntitle: Test Doc 1\ntimestamp: 2026-08-09T00:00:00Z\ntype: decision\n---\nWe decided to use src/auth.rs for auth.\n",
    );

    let output = ws.cmd().args(["blame", "src/auth.rs"]).output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success());
    assert!(stdout.contains("src/auth.rs"));
    assert!(stdout.contains("test-doc-1.md"));
    assert!(stdout.contains("We decided to use src/auth.rs for auth."));
}

#[test]
fn test_blame_multiple_docs_ordering() {
    let ws = TestWorkspace::new("blame-multi");
    ws.write_mem(
        "test-doc-old.md",
        "---\ntitle: Old Doc\ntimestamp: 2025-01-01T00:00:00Z\ntype: decision\n---\nRef src/auth.rs older.\n",
    );
    ws.write_mem(
        "test-doc-new.md",
        "---\ntitle: New Doc\ntimestamp: 2026-08-10T00:00:00Z\ntype: decision\n---\nRef src/auth.rs newer.\n",
    );

    let output = ws.cmd().args(["blame", "src/auth.rs"]).output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success());

    let idx_new = stdout.find("test-doc-new.md").unwrap();
    let idx_old = stdout.find("test-doc-old.md").unwrap();
    assert!(idx_new < idx_old);
}

#[test]
fn test_blame_zero_refs() {
    let ws = TestWorkspace::new("blame-zero");
    let output = ws
        .cmd()
        .args(["blame", "src/nonexistent.rs"])
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success());
    assert!(stdout.contains("No decisions on record for src/nonexistent.rs"));
}

#[test]
fn test_blame_directory() {
    let ws = TestWorkspace::new("blame-dir");
    seed_sample_rust_project(&ws);
    ws.write_mem(
        "test-doc-cmd.md",
        "---\ntimestamp: 2026-08-10T00:00:00Z\ntype: decision\n---\nWe touch src/cmd/map.rs here.\n",
    );

    let output = ws.cmd().args(["blame", "src/cmd"]).output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success());
    assert!(stdout.contains("src/cmd/map.rs"));
    assert!(stdout.contains("test-doc-cmd.md"));
}

#[test]
fn test_blame_json() {
    let ws = TestWorkspace::new("blame-json");
    ws.write_mem(
        "test-doc-old.md",
        "---\ntitle: Old Doc\ntimestamp: 2025-01-01T00:00:00Z\ntype: decision\n---\nRef src/auth.rs older.\n",
    );
    ws.write_mem(
        "test-doc-new.md",
        "---\ntitle: New Doc\ntimestamp: 2026-08-10T00:00:00Z\ntype: decision\n---\nRef src/auth.rs newer.\n",
    );

    let output = ws
        .cmd()
        .args(["blame", "src/auth.rs", "--json"])
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success());
    let val: serde_json::Value = serde_json::from_str(&stdout).expect("Valid JSON");
    assert!(val.is_object());
    let obj = val.as_object().unwrap();
    assert!(obj.contains_key("src/auth.rs"));
    assert!(obj["src/auth.rs"].as_array().unwrap().len() >= 2);
}

#[test]
fn test_map_against_repo() {
    let ws = TestWorkspace::new("map");
    seed_sample_rust_project(&ws);
    ws.write_mem(
        "auth-decision.md",
        "---\ntitle: Auth Decision\ntimestamp: 2026-08-10T00:00:00Z\ntype: decision\n---\nWe placed auth in src/auth.rs.\n",
    );

    let output = ws.cmd().args(["map"]).output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(!stdout.is_empty(), "heald map must emit stdout");
    assert!(stdout.contains("# Repository Map"));
    assert!(stdout.contains("see auth-decision.md"));

    let map_file = ws.project.join(".heald/map.md");
    assert!(map_file.exists());
    let content = fs::read_to_string(map_file).unwrap();
    assert!(content.len() <= 6500);
    assert!(content.contains("see "));
}

#[test]
fn test_context_and_memory_index() {
    let ws = TestWorkspace::new("context-index");
    ws.write_mem(
        "auto-index-doc.md",
        "---\ntitle: Auto Index Test\ntimestamp: 2026-08-15T00:00:00Z\ntype: decision\ntags: [pinned]\n---\nAuto generated index test content.\n",
    );

    let output = ws.cmd().args(["context", "agents"]).output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Project Memory Manifest"));
    assert!(stdout.contains("Auto Index Test"));
    assert!(stdout.contains("auto-index-doc.md"));

    let index_file = ws.mem_dir().join("index.md");
    assert!(index_file.exists());
    let index_content = fs::read_to_string(index_file).unwrap();
    assert!(index_content.contains("Project Memory Manifest"));
    assert!(index_content.contains("Auto Index Test"));
}

#[test]
fn test_skill_commands_lifecycle() {
    let ws = TestWorkspace::new("skill-lifecycle");
    let output_list = ws.cmd().args(["skill", "list"]).output().unwrap();
    assert!(output_list.status.success());

    let temp_skill_file = ws.project.join("temp_test_skill.md");
    let test_skill_content = "---\ntype: skill\ntitle: test-search-skill\ndescription: A test skill for search\ntriggers: [searching, testing-search]\n---\nTest skill body content for testing.\n";
    fs::write(&temp_skill_file, test_skill_content).unwrap();

    let output_install = ws
        .cmd()
        .args([
            "skill",
            "install",
            temp_skill_file.to_str().unwrap(),
            "--name",
            "test-search-skill",
        ])
        .output()
        .unwrap();
    assert!(output_install.status.success());

    let output_search = ws
        .cmd()
        .args(["skill", "search", "testing-search"])
        .output()
        .unwrap();
    assert!(output_search.status.success());
    let search_stdout = String::from_utf8(output_search.stdout).unwrap();
    assert!(search_stdout.contains("test-search-skill"));

    let output_info = ws
        .cmd()
        .args(["skill", "info", "test-search-skill"])
        .output()
        .unwrap();
    assert!(output_info.status.success());
    let info_stdout = String::from_utf8(output_info.stdout).unwrap();
    assert!(info_stdout.contains("Test skill body content for testing."));
}

#[test]
fn test_mcp_server_stdio_interaction() {
    use std::io::Write;
    use std::process::Stdio;

    let ws = TestWorkspace::new("mcp-stdio");
    seed_sample_rust_project(&ws);

    let mut child = ws
        .cmd()
        .args(["mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("failed to start mcp server");

    let reqs = vec![
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
        serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}),
        serde_json::json!({
            "jsonrpc":"2.0","id":3,"method":"tools/call",
            "params":{"name":"heald_remember","arguments":{"type":"decision","title":"MCP Stdio Test Memory","body":"Memory written via MCP test suite"}}
        }),
        serde_json::json!({
            "jsonrpc":"2.0","id":4,"method":"tools/call",
            "params":{"name":"heald_recall","arguments":{"query":"MCP Stdio Test","compact":true}}
        }),
        serde_json::json!({
            "jsonrpc":"2.0","id":5,"method":"tools/call",
            "params":{"name":"heald_finalize","arguments":{"summary":"Completed session via MCP tool call."}}
        }),
        serde_json::json!({
            "jsonrpc":"2.0","id":6,"method":"tools/call",
            "params":{"name":"heald_preflight","arguments":{"paths":["src/main.rs","src/okf.rs"]}}
        }),
        serde_json::json!({
            "jsonrpc":"2.0","id":7,"method":"tools/call",
            "params":{"name":"heald_hook","arguments":{"action":"status"}}
        }),
        serde_json::json!({
            "jsonrpc":"2.0","id":8,"method":"tools/call",
            "params":{"name":"heald_prime","arguments":{}}
        }),
        serde_json::json!({
            "jsonrpc":"2.0","id":9,"method":"tools/call",
            "params":{"name":"heald_locate","arguments":{"query":"run_clean"}}
        }),
        serde_json::json!({
            "jsonrpc":"2.0","id":10,"method":"tools/call",
            "params":{"name":"heald_context","arguments":{"task":"nonexistent_xyz_999","strict_intent":true}}
        }),
    ];

    {
        let stdin = child.stdin.as_mut().unwrap();
        for req in &reqs {
            writeln!(stdin, "{}", serde_json::to_string(req).unwrap()).unwrap();
        }
    }

    let output = child.wait_with_output().expect("failed to read output");
    let stdout = String::from_utf8(output.stdout).unwrap();

    assert!(stdout.contains("\"protocolVersion\":\"2024-11-05\""));
    assert!(stdout.contains("heald_prime"));
    assert!(stdout.contains("heald_locate"));
    assert!(stdout.contains("heald_context"));
    assert!(stdout.contains("heald_recall"));
    assert!(stdout.contains("heald_remember"));
    assert!(stdout.contains("heald_finalize"));
    assert!(stdout.contains("Saved memory to"));
    assert!(stdout.contains("MCP Stdio Test Memory"));
    assert!(stdout.contains("Session finalized and logged successfully"));
    assert!(stdout.contains("src/main.rs") && stdout.contains("src/okf.rs"));
    assert!(stdout.contains("# Heald Prime"));
    assert!(stdout.contains("L2-L5"));
    assert!(stdout.contains("Included 0/1 memory documents"));
}

#[test]
fn test_context_compact_mode() {
    let ws = TestWorkspace::new("context-compact");
    ws.write_mem(
        "compact-sample.md",
        "---\ntitle: Compact Sample Decision\ntimestamp: 2026-08-20T00:00:00Z\ntype: decision\n---\n- First key invariant\n- Second key invariant\n",
    );

    let output = ws
        .cmd()
        .args(["context", "agents", "--compact"])
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("### Compact Sample Decision"));
    assert!(!stdout.contains("### Memory Index"));
    assert!(stdout.contains("<!-- Heald Context: Included 1/1 memory documents"));
}

#[test]
fn test_context_relevant_query_bm25() {
    let ws = TestWorkspace::new("context-bm25");
    ws.write_mem(
        "jwt-auth-decision.md",
        "---\ntitle: JWT Auth Decision\ntimestamp: 2026-08-10T00:00:00Z\ntype: decision\n---\nWe implemented JWT authentication and token refresh policies.\n",
    );
    ws.write_mem(
        "database-migration-decision.md",
        "---\ntitle: Database Migration Decision\ntimestamp: 2026-08-11T00:00:00Z\ntype: decision\n---\nPostgreSQL migrations and schema index configuration.\n",
    );

    let output = ws
        .cmd()
        .args([
            "context",
            "agents",
            "--relevant",
            "authentication token refresh",
        ])
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("# JWT Auth Decision"));
    assert!(stdout.contains("# Database Migration Decision"));
    let idx_auth = stdout.find("# JWT Auth Decision").unwrap();
    let idx_db = stdout.find("# Database Migration Decision").unwrap();
    assert!(idx_auth < idx_db);
}

#[test]
fn test_compact_command_dedup_and_archive() {
    let ws = TestWorkspace::new("compact-cmd");
    ws.write_mem(
        "duplicate-test-v1.md",
        "---\ntitle: Unique Feature Test\ntimestamp: 2025-01-01T00:00:00Z\ntype: decision\n---\nOlder version.\n",
    );
    ws.write_mem(
        "duplicate-test-v2.md",
        "---\ntitle: Unique Feature Test\ntimestamp: 2026-08-20T00:00:00Z\ntype: decision\n---\nNewer version.\n",
    );

    let log_path = ws.mem_dir().join("log.md");
    fs::write(
        &log_path,
        "---\ntype: log\n---\n# Memory Log\n\n## Session 2026-08-20T10:00:00Z\n\nWorked on CLI testing\n\n## Session 2026-08-20T11:00:00Z\n\nWorked on CLI testing\n\n## Session 2026-08-20T12:00:00Z\n\nCompleted CLI test suite\n",
    )
    .unwrap();

    let output = ws.cmd().args(["compact"]).output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Compacting Heald memories and session logs"));

    let archive_dir = ws.mem_dir().join("archive");
    assert!(archive_dir.join("duplicate-test-v1.md").exists());
    assert!(ws.mem_dir().join("duplicate-test-v2.md").exists());

    let log_content = fs::read_to_string(&log_path).unwrap();
    assert_eq!(log_content.matches("Worked on CLI testing").count(), 1);
    assert!(log_content.contains("Completed CLI test suite"));
}

#[test]
fn test_doctor_validations() {
    let ws = TestWorkspace::new("doctor");
    ws.write_mem(
        "orphan-ref-doc.md",
        "---\ntitle: Orphan Ref Doc\ntype: decision\n---\nWe modified non_existent_file_xyz.rs in this task.\n",
    );

    let output = ws.cmd().args(["doctor"]).output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Validating memory documents & cross-references"));
    assert!(stdout.contains("WARNING (Orphan Reference)"));
    assert!(stdout.contains("WARNING (Fixture in Active Store)"));
}

#[test]
fn test_clean_clustering_and_pruning() {
    let ws = TestWorkspace::new("clean");
    ws.write_mem(
        "instagram-oauth-flow.md",
        "---\ntitle: Instagram OAuth Flow\ntimestamp: 2026-08-20T00:00:00Z\ntype: decision\n---\nConfigured Instagram OAuth token exchange in src/auth.rs.\n",
    );
    ws.write_mem(
        "youtube-oauth-refresh.md",
        "---\ntitle: YouTube OAuth Token Refresh\ntimestamp: 2026-08-21T00:00:00Z\ntype: decision\n---\nAdded YouTube token refresh and connection status.\n",
    );
    ws.write_mem(
        "bump-app-version-103.md",
        "---\ntitle: App Release Version 1.0.3\ntimestamp: 2026-08-22T00:00:00Z\ntype: decision\n---\nBumped version in package.json.\n",
    );

    let output = ws
        .cmd()
        .args(["clean", "--threshold", "2"])
        .output()
        .unwrap();
    assert!(output.status.success());

    let consolidated = ws
        .mem_dir()
        .join("consolidated-social-integrations-and-oauth.md");
    assert!(consolidated.exists());

    let archive_dir = ws.mem_dir().join("archive");
    assert!(archive_dir.join("instagram-oauth-flow.md").exists());
    assert!(archive_dir.join("youtube-oauth-refresh.md").exists());
    assert!(archive_dir.join("bump-app-version-103.md").exists());
}

#[test]
fn test_learn_scan_and_query() {
    let ws = TestWorkspace::new("learn");
    seed_sample_rust_project(&ws);

    let output_scan = ws.cmd().args(["learn", "--scan"]).output().unwrap();
    assert!(output_scan.status.success());
    let stdout_scan = String::from_utf8(output_scan.stdout).unwrap();
    assert!(stdout_scan.contains("Learned"));

    assert!(ws.project.join(".heald/knowledge/features.json").exists());
    assert!(ws.project.join(".heald/knowledge/feature-map.md").exists());

    let output_query = ws.cmd().args(["learn", "clean"]).output().unwrap();
    assert!(output_query.status.success());
    let stdout_query = String::from_utf8(output_query.stdout).unwrap();
    assert!(stdout_query.contains("clean.rs") && stdout_query.contains("L2-L5"));

    let output_record = ws
        .cmd()
        .args([
            "learn",
            "--record",
            "--feature",
            "Testing",
            "--notes",
            "Run cargo test before pushing",
        ])
        .output()
        .unwrap();
    assert!(output_record.status.success());
}

#[test]
fn test_context_intent_slicing_task() {
    let ws = TestWorkspace::new("intent-slice");
    ws.write_mem(
        "db-intent-test.md",
        "---\ntitle: Database Isolation Test\ntimestamp: 2026-08-11T00:00:00Z\ntype: decision\n---\nPostgreSQL transaction isolation and query optimization.\n",
    );
    ws.write_mem(
        "youtube-oauth.md",
        "---\ntitle: YouTube OAuth Token Refresh\ntimestamp: 2026-08-21T00:00:00Z\ntype: decision\n---\nYouTube OAuth token refresh.\n",
    );

    let output = ws
        .cmd()
        .args([
            "context",
            "agents",
            "--task",
            "PostgreSQL database transaction isolation",
            "--strict-intent",
        ])
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("[Intent-Sliced]"));
    assert!(stdout.contains("Database Isolation Test"));
    assert!(!stdout.contains("# YouTube OAuth Token Refresh"));
    assert!(stdout.contains("Included 1/2 memory documents"));
}

#[test]
fn test_symbol_drift_detection_and_fix() {
    let ws = TestWorkspace::new("drift");
    seed_sample_rust_project(&ws);

    let test_file = ws.mem_dir().join("drift-detect.md");
    fs::write(
        &test_file,
        "---\ntitle: Test Drift Detect\ntimestamp: 2026-08-20T00:00:00Z\ntype: decision\n---\nWe invoke src/auth.rs::run_clean for maintenance.\n",
    )
    .unwrap();

    let output = ws.cmd().args(["drift"]).output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("[MOVED]"));
    assert!(stdout.contains("run_clean"));
    assert!(stdout.contains("src/cmd/clean.rs"));

    let output_fix = ws.cmd().args(["drift", "--fix"]).output().unwrap();
    assert!(output_fix.status.success());
    let fixed_content = fs::read_to_string(&test_file).unwrap();
    assert!(fixed_content.contains("src/cmd/clean.rs::run_clean"));
}

#[test]
fn test_git_hook_lifecycle() {
    let ws = TestWorkspace::new("hooks");
    ws.init_git();

    let output_install = ws.cmd().args(["hook", "install"]).output().unwrap();
    assert!(output_install.status.success());
    assert!(
        String::from_utf8(output_install.stdout)
            .unwrap()
            .contains("Successfully installed")
    );

    let output_status = ws.cmd().args(["hook", "status"]).output().unwrap();
    assert!(output_status.status.success());
    assert!(
        String::from_utf8(output_status.stdout)
            .unwrap()
            .contains("Active (Installed)")
    );

    let output_uninstall = ws.cmd().args(["hook", "uninstall"]).output().unwrap();
    assert!(output_uninstall.status.success());
    assert!(
        String::from_utf8(output_uninstall.stdout)
            .unwrap()
            .contains("Uninstalled")
    );
}

#[test]
fn test_preflight_command() {
    let ws = TestWorkspace::new("preflight");
    seed_sample_rust_project(&ws);

    let output = ws
        .cmd()
        .args(["preflight", "src/cmd/clean.rs"])
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Target File:   src/cmd/clean.rs"));
    assert!(stdout.contains("Architecture:  Memory Consolidation & Clean"));
    assert!(stdout.contains("Key Defined Symbols"));
    assert!(stdout.contains("Safety Invariants & Hazards"));
}

#[test]
fn test_sync_does_not_leak_project_rules_into_global_agents_md() {
    let ws = TestWorkspace::new("sync-isolation");
    fs::write(
        ws.home.join(".heald/rules/universal.md"),
        "---\ntype: rule\ntitle: Universal Rule\n---\nUNIVERSAL_RULE_MARKER\n",
    )
    .unwrap();
    fs::create_dir_all(ws.project.join(".heald/rules")).unwrap();
    fs::write(
        ws.project.join(".heald/rules/local.md"),
        "---\ntype: rule\ntitle: Project Local Rule\n---\nPROJECT_LOCAL_RULE_MARKER\n",
    )
    .unwrap();

    let output = ws.cmd().args(["sync"]).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let global = fs::read_to_string(ws.home.join(".heald/AGENTS.md")).unwrap();
    let local = fs::read_to_string(ws.project.join("AGENTS.md")).unwrap();

    assert!(global.contains("UNIVERSAL_RULE_MARKER"));
    assert!(!global.contains("PROJECT_LOCAL_RULE_MARKER"));
    assert!(!local.contains("UNIVERSAL_RULE_MARKER"));
    assert!(local.contains("PROJECT_LOCAL_RULE_MARKER"));
    assert!(local.contains("AGENTS.md"));
    assert!(local.lines().count() <= 40);
    assert!(global.lines().count() <= 200);
}

#[test]
fn test_replay_command() {
    let ws = TestWorkspace::new("replay");
    let output = ws.cmd().args(["replay"]).output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("HEALD BLACKBOX SESSION REPLAY TELEMETRY"));
    assert!(stdout.contains("Telemetry Status: Verified"));
}

#[test]
fn test_prime_command_compact_card() {
    let ws = TestWorkspace::new("prime");
    seed_sample_rust_project(&ws);
    ws.write_mem(
        "arch-choice.md",
        "---\ntitle: Zero Regression Policy\ntype: decision\ntags: [pinned]\n---\nNever break working APIs.\n",
    );

    let output = ws.cmd().args(["prime"]).output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("# Heald Prime"));
    assert!(stdout.contains("cargo test"));
    assert!(stdout.contains("Zero Regression Policy"));
    assert!(stdout.contains("Search memory before editing"));
    assert!(
        stdout.len() <= 2000,
        "Prime card too large: {} bytes",
        stdout.len()
    );
}

#[test]
fn test_context_strict_no_fallback_and_budget_accounting() {
    let ws = TestWorkspace::new("strict-budget");
    ws.write_mem(
        "real-decision.md",
        "---\ntitle: Real Architecture Decision\ntimestamp: 2026-08-20T00:00:00Z\ntype: decision\n---\nWe use BM25 scoring.\n",
    );
    ws.write_mem(
        "fixture-doc.md",
        "---\ntitle: Fixture Should Be Excluded\ntype: decision\nkind: fixture\n---\nBM25 fixture noise.\n",
    );
    ws.write_mem(
        "other-project-doc.md",
        "---\ntitle: Other Project Doc\ntype: decision\nproject: unrelated_other_repo\n---\nBM25 unrelated project.\n",
    );

    // 1. Non-matching strict query must return 0/1 (never fall back to all docs)
    let out_strict = ws
        .cmd()
        .args([
            "context",
            "agents",
            "--task",
            "xylophone_nonexistent",
            "--strict-intent",
        ])
        .output()
        .unwrap();
    assert!(out_strict.status.success());
    let s_strict = String::from_utf8(out_strict.stdout).unwrap();
    assert!(
        s_strict.contains("Included 0/1 memory documents"),
        "got: {}",
        s_strict
    );
    assert!(!s_strict.contains("Real Architecture Decision"));
    assert!(!s_strict.contains("Fixture Should Be Excluded"));
    assert!(!s_strict.contains("Other Project Doc"));

    // 2. --budget 1 must respect budget (no index/nav dump)
    let out_budget = ws
        .cmd()
        .args(["context", "agents", "--budget", "1"])
        .output()
        .unwrap();
    assert!(out_budget.status.success());
    let s_budget = String::from_utf8(out_budget.stdout).unwrap();
    assert!(
        s_budget.len() < 250,
        "budget 1 leaked {} bytes: {}",
        s_budget.len(),
        s_budget
    );
    assert!(s_budget.contains("Included 0/1 memory documents"));
}

#[test]
fn test_locate_and_staleness_refresh() {
    let ws = TestWorkspace::new("locate-stale");
    seed_sample_rust_project(&ws);

    let out1 = ws.cmd().args(["locate", "verify_token"]).output().unwrap();
    assert!(out1.status.success());
    let s1 = String::from_utf8(out1.stdout).unwrap();
    assert!(s1.contains("src/auth.rs:L2-L4"), "got: {}", s1);
    assert!(s1.contains("Verify JWT token."));

    // Modify src/auth.rs to shift verify_token down by 2 lines and ensure auto-refresh catches it
    ws.write_src(
        "src/auth.rs",
        "// extra line 1\n// extra line 2\n/// Verify JWT token.\npub fn verify_token(tok: &str) -> bool {\n    !tok.is_empty()\n}\n",
    );
    let out2 = ws.cmd().args(["locate", "verify_token"]).output().unwrap();
    assert!(out2.status.success());
    let s2 = String::from_utf8(out2.stdout).unwrap();
    assert!(
        s2.contains("src/auth.rs:L4-L6"),
        "stale index not refreshed: {}",
        s2
    );
}

#[test]
fn test_drift_line_numbers_and_orphan_consistency() {
    let ws = TestWorkspace::new("drift-lines");
    seed_sample_rust_project(&ws);
    ws.write_mem(
        "line-drift.md",
        "---\ntitle: Line Drift Doc\ntype: decision\n---\nSee `verify_token` at src/auth.rs:999 and missing_file_abc.rs.\n",
    );

    let out = ws.cmd().args(["drift", "--json"]).output().unwrap();
    assert!(out.status.success());
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(s.contains("999"));
    assert!(s.contains("missing_file_abc.rs"));
    assert!(s.contains("OrphanPath"));
}

#[test]
fn test_ast_locate_all_seven_languages() {
    let ws = TestWorkspace::new("ast-7-langs");
    ws.write_src(
        "src/lib.rs",
        "pub fn rust_entry() {\n    println!(\"ok\");\n}\n",
    );
    ws.write_src("pkg/worker.py", "def py_worker(x):\n    return x * 2\n");
    ws.write_src("cmd/server.go", "package main\nfunc goServe() {\n}\n");
    ws.write_src(
        "web/util.js",
        "export function jsHelper() {\n  return 1;\n}\n",
    );
    ws.write_src(
        "web/Widget.jsx",
        "export function JsxWidget() {\n  return <div />;\n}\n",
    );
    ws.write_src(
        "web/service.ts",
        "export function tsFetch(id: string): string {\n  return id;\n}\n",
    );
    ws.write_src(
        "web/App.tsx",
        "export function TsxApp() {\n  return <main />;\n}\n",
    );

    let checks = [
        ("rust_entry", "src/lib.rs:L1-L3"),
        ("py_worker", "pkg/worker.py:L1-L2"),
        ("goServe", "cmd/server.go:L2-L3"),
        ("jsHelper", "web/util.js:L1-L3"),
        ("JsxWidget", "web/Widget.jsx:L1-L3"),
        ("tsFetch", "web/service.ts:L1-L3"),
        ("TsxApp", "web/App.tsx:L1-L3"),
    ];

    for (sym, expected) in checks {
        let out = ws.cmd().args(["locate", sym]).output().unwrap();
        assert!(out.status.success());
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(
            stdout.contains(expected),
            "expected `{}` in locate output for `{}`:\n{}",
            expected,
            sym,
            stdout
        );
    }
}

// Keep unused Path import suppressed if needed
#[allow(dead_code)]
fn _touch_path(_p: &Path) {}
