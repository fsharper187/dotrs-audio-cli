#![no_std]
#![no_main]
#![forbid(unsafe_code)]
#![windows_subsystem = "console"]

extern crate alloc;

mod audit;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use dotrs::System::Console;
use dotrs::System::Diagnostics::{ProcessOutput, ProcessStartInfo, Stdio, Stopwatch};
use dotrs::System::Environment;
use dotrs::System::IO::{Directory, File, Path, PathBuf};

const MAX_LIB_BUILD_MS: i64 = 5_000;
const DEFAULT_DEBIAN_DISTRO: &str = "dotrs-debian";
const DEFAULT_ALPINE_DISTRO: &str = "dotrs-alpine";
const DEFAULT_WSL_TARGET_DIR: &str = "/home/dotrs/.cache/dotrs-audio-cli-target";

const FORBIDDEN_LINK_TOKENS: [&str; 8] = [
    "ws2_32",
    "secur32",
    "crypt32",
    "ncrypt",
    "libssl",
    "libcrypto",
    "libpulse",
    "libasound",
];

struct EnvMetrics {
    label: String,
    phase1_ms: i64,
    phase2_ms: i64,
    phase3_ms: i64,
    pass_count: usize,
    imported_libs: Vec<String>,
}

struct WslConfig {
    primary_distro: String,
    musl_distro: String,
    debian_target_dir: String,
    alpine_target_dir: String,
}

fn format_secs(ms: i64) -> String {
    let safe = if ms < 0 { 0 } else { ms };
    format!("{}.{:03}", safe / 1000, safe % 1000)
}

fn windows_path_to_wsl(win_path: &str) -> String {
    let clean = win_path.strip_prefix("\\\\?\\").unwrap_or(win_path);
    let mut chars = clean.chars();
    if let (Some(drive), Some(':')) = (chars.next(), chars.next())
        && drive.is_ascii_alphabetic()
    {
        let rest = chars
            .as_str()
            .trim_start_matches(['\\', '/'])
            .replace('\\', "/");
        let lower = drive.to_ascii_lowercase();
        if rest.is_empty() {
            return format!("/mnt/{lower}");
        }
        return format!("/mnt/{lower}/{rest}");
    }
    clean.replace('\\', "/")
}

fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    let limit = h.len().saturating_sub(n.len());
    let mut i = 0usize;
    while i <= limit {
        let end = i.saturating_add(n.len());
        if let Some(sub) = h.get(i..end)
            && sub.eq_ignore_ascii_case(n)
        {
            return true;
        }
        i = i.saturating_add(1);
    }
    false
}

fn parse_json_string(src: &str, start_quote: usize) -> Option<(String, usize)> {
    let rest = src.get(start_quote..)?;
    let mut chars = rest.char_indices();
    if chars.next()?.1 != '"' {
        return None;
    }
    let mut out = String::new();
    while let Some((off, ch)) = chars.next() {
        match ch {
            '"' => return Some((out, start_quote.saturating_add(off).saturating_add(1))),
            '\\' => {
                let (_, esc) = chars.next()?;
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    other => out.push(other),
                }
            }
            c => out.push(c),
        }
    }
    None
}

fn extract_json_string_field(src: &str, key: &str) -> Option<String> {
    let marker = format!("\"{key}\"");
    let key_pos = src.find(&marker)?;
    let after_key = key_pos.saturating_add(marker.len());
    let rest = src.get(after_key..)?;
    let colon_rel = rest.find(':')?;
    let val_area = rest.get(colon_rel.saturating_add(1)..)?;
    let quote_rel = val_area.find('"')?;
    let abs_quote = after_key
        .saturating_add(colon_rel)
        .saturating_add(1)
        .saturating_add(quote_rel);
    parse_json_string(src, abs_quote).map(|(v, _)| v)
}

fn load_wsl_config(repo_root: &PathBuf) -> WslConfig {
    let mut cfg = WslConfig {
        primary_distro: String::from(DEFAULT_DEBIAN_DISTRO),
        musl_distro: String::from(DEFAULT_ALPINE_DISTRO),
        debian_target_dir: String::from(DEFAULT_WSL_TARGET_DIR),
        alpine_target_dir: String::from(DEFAULT_WSL_TARGET_DIR),
    };
    let env_path = repo_root.join("../dotrs/target/wsl-env.json");
    if let Ok(raw) = File::read_all_text(&env_path) {
        if let Some(p) = extract_json_string_field(&raw, "primary_distro")
            && !p.is_empty()
        {
            cfg.primary_distro = p;
        }
        if let Some(m) = extract_json_string_field(&raw, "musl_distro")
            && !m.is_empty()
        {
            cfg.musl_distro = m;
        }
    }
    cfg
}

fn search_repo_root(start: Path<'_>) -> Option<PathBuf> {
    let mut cur: Option<Path<'_>> = Some(start);
    for _ in 0..8 {
        let p = cur?;
        let manifest = p.join("Cargo.toml");
        let core_dir = p.join("crates").join("dotrs-audio-cli-core");
        if File::exists(&manifest) && Directory::exists(&core_dir) {
            return Some(p.to_path_buf());
        }
        cur = p.parent();
    }
    None
}

fn resolve_repo_root() -> Result<PathBuf, String> {
    if let Ok(cwd) = Environment::current_dir()
        && let Some(found) = search_repo_root(cwd.as_path())
    {
        return Ok(found);
    }
    if let Ok(exe) = Environment::current_exe()
        && let Some(found) = search_repo_root(exe.as_path())
    {
        return Ok(found);
    }
    Err(String::from(
        "dotrs-audio-cli リポジトリルートを特定できませんでした",
    ))
}

fn parse_coff_imports(output: &str) -> Vec<String> {
    let mut libs: Vec<String> = Vec::new();
    let mut in_block = false;
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line == "Import {" || line == "DelayImport {" {
            in_block = true;
            continue;
        }
        if in_block && line == "}" {
            in_block = false;
            continue;
        }
        if in_block && let Some(rest) = line.strip_prefix("Name:") {
            let name = rest.trim();
            if !name.is_empty() && !libs.iter().any(|existing| existing == name) {
                libs.push(String::from(name));
            }
        }
    }
    libs
}

fn parse_readelf_needed(output: &str) -> Vec<String> {
    let mut libs: Vec<String> = Vec::new();
    for raw_line in output.lines() {
        if !raw_line.contains("(NEEDED)") {
            continue;
        }
        let (Some(open), Some(close)) = (raw_line.rfind('['), raw_line.rfind(']')) else {
            continue;
        };
        let start = open.saturating_add(1);
        if start < close
            && let Some(name) = raw_line.get(start..close)
        {
            let trimmed = name.trim();
            if !trimmed.is_empty() && !libs.iter().any(|existing| existing == trimmed) {
                libs.push(String::from(trimmed));
            }
        }
    }
    libs
}

fn check_forbidden_libs(label: &str, libs: &[String], is_windows: bool) -> Result<(), String> {
    if libs.is_empty() {
        return Err(format!(
            "[{label}] link-probe のインポートライブラリが 0 件でした"
        ));
    }
    let mut violations: Vec<String> = Vec::new();
    for lib in libs {
        for &tok in &FORBIDDEN_LINK_TOKENS {
            if contains_ignore_ascii_case(lib, tok) {
                violations.push(format!("{lib} ({tok})"));
                break;
            }
        }
    }
    Console::write_line(&format!(
        "[{label}] link-probe インポート一覧 ({} 件): {}",
        libs.len(),
        libs.join(", ")
    ));
    if !violations.is_empty() {
        return Err(format!(
            "[{label}] 禁止ライブラリリンクが検出されました: {}",
            violations.join(", ")
        ));
    }
    if is_windows {
        let mut unexpected: Vec<String> = Vec::new();
        let mut has_ole32 = false;
        for lib in libs {
            if lib.eq_ignore_ascii_case("ole32.dll") {
                has_ole32 = true;
            } else if !lib.eq_ignore_ascii_case("kernel32.dll") {
                unexpected.push(lib.clone());
            }
        }
        if !unexpected.is_empty() {
            return Err(format!(
                "[{label}] 許可外 Windows DLL インポートが検出されました: {}",
                unexpected.join(", ")
            ));
        }
        if !has_ole32 {
            return Err(format!(
                "[{label}] WASAPI COM 用の ole32.dll インポートが見つかりません（DCE 除去の疑い）"
            ));
        }
        Console::write_line(&format!(
            "[{label}] [PASS] Windows DLL 最小リンク監査: KERNEL32.dll / ole32.dll のみ"
        ));
    } else {
        let mut unexpected: Vec<String> = Vec::new();
        for lib in libs {
            let is_libc = lib == "libc.so.6" || lib.starts_with("libc.musl-");
            if !is_libc {
                unexpected.push(lib.clone());
            }
        }
        if !unexpected.is_empty() {
            return Err(format!(
                "[{label}] 許可外 Linux NEEDED ライブラリが検出されました: {}",
                unexpected.join(", ")
            ));
        }
        Console::write_line(&format!(
            "[{label}] [PASS] Linux NEEDED 最小リンク監査: 標準 libc のみ"
        ));
    }
    Console::write_line(&format!(
        "[{label}] [PASS] 禁止 8 ライブラリ非リンク監査: 0 件"
    ));
    Ok(())
}

fn resolve_llvm_readobj() -> String {
    if let Ok(out) = ProcessStartInfo::new("rustc")
        .arg("--print")
        .arg("sysroot")
        .stdin(Stdio::Null)
        .stdout(Stdio::Piped)
        .stderr(Stdio::Piped)
        .create_no_window(true)
        .output()
        && out.success()
    {
        let sysroot = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !sysroot.is_empty() {
            let candidate = PathBuf::from(sysroot)
                .join("lib")
                .join("rustlib")
                .join("x86_64-pc-windows-msvc")
                .join("bin")
                .join("llvm-readobj.exe");
            if File::exists(&candidate) {
                return candidate.into_string();
            }
        }
    }
    String::from("llvm-readobj.exe")
}

fn verify_suite_output(label: &str, out: &ProcessOutput) -> Result<usize, String> {
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    Console::write(&stdout);
    if !out.success() {
        return Err(format!(
            "[{label}] テストスイートが異常終了しました (code={})\nstderr: {}",
            out.exit_code(),
            stderr.trim()
        ));
    }
    if stdout.lines().any(|line| line.starts_with("FAIL:")) {
        return Err(format!("[{label}] FAIL 項目が検出されました"));
    }
    let pass_count = stdout
        .lines()
        .filter(|line| line.starts_with("PASS:"))
        .count();
    if pass_count == 0 {
        return Err(format!("[{label}] PASS 出力が 0 件でした"));
    }
    Ok(pass_count)
}

fn run_local_env(label: &str, repo_root: &PathBuf, is_windows: bool) -> Result<EnvMetrics, String> {
    Console::write_line(&format!("\n=== [{label}] ビルド・テスト・非リンク監査 ==="));

    let sw1 = Stopwatch::start_new();
    let p1 = ProcessStartInfo::new("cargo")
        .arg("build")
        .arg("--lib")
        .arg("-p")
        .arg("dotrs-audio-cli-core")
        .arg("-p")
        .arg("dotrs-audio-cli-link-probe")
        .working_dir(repo_root)
        .stdin(Stdio::Null)
        .stdout(Stdio::Piped)
        .stderr(Stdio::Piped)
        .create_no_window(true)
        .output()
        .map_err(|e| format!("[{label}] Phase 1 cargo build 起動失敗: {e}"))?;
    let phase1_ms = sw1.elapsed_millis();
    if !p1.success() {
        return Err(format!(
            "[{label}] Phase 1 ビルド失敗:\n{}",
            String::from_utf8_lossy(&p1.stderr)
        ));
    }
    Console::write_line(&format!(
        "[{label}] Phase 1 (lib + link-probe): {} 秒 (上限 5.000 秒)",
        format_secs(phase1_ms)
    ));
    if phase1_ms > MAX_LIB_BUILD_MS {
        return Err(format!(
            "[{label}] Phase 1 ビルド秒数が上限 5.000 秒を超過しました: {} 秒",
            format_secs(phase1_ms)
        ));
    }

    let sw2 = Stopwatch::start_new();
    let p2 = ProcessStartInfo::new("cargo")
        .arg("build")
        .arg("--bin")
        .arg("dotrs-audio-cli")
        .arg("-p")
        .arg("dotrs-audio-cli")
        .arg("--bin")
        .arg("dotrs-audio-cli-test-suite")
        .arg("-p")
        .arg("dotrs-audio-cli-test-suite")
        .working_dir(repo_root)
        .stdin(Stdio::Null)
        .stdout(Stdio::Piped)
        .stderr(Stdio::Piped)
        .create_no_window(true)
        .output()
        .map_err(|e| format!("[{label}] Phase 2 cargo build 起動失敗: {e}"))?;
    let phase2_ms = sw2.elapsed_millis();
    if !p2.success() {
        return Err(format!(
            "[{label}] Phase 2 ビルド失敗:\n{}",
            String::from_utf8_lossy(&p2.stderr)
        ));
    }
    Console::write_line(&format!(
        "[{label}] Phase 2 (cli + suite build): {} 秒",
        format_secs(phase2_ms)
    ));

    let target_base = match Environment::get_var("CARGO_TARGET_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => repo_root.join("target"),
    };
    let suite_bin = if is_windows {
        target_base
            .join("debug")
            .join("dotrs-audio-cli-test-suite.exe")
    } else {
        target_base.join("debug").join("dotrs-audio-cli-test-suite")
    };
    let sw3 = Stopwatch::start_new();
    let p3 = ProcessStartInfo::new(suite_bin.as_str())
        .working_dir(repo_root)
        .stdin(Stdio::Null)
        .stdout(Stdio::Piped)
        .stderr(Stdio::Piped)
        .create_no_window(true)
        .output()
        .map_err(|e| format!("[{label}] Phase 3 suite 実行失敗: {e}"))?;
    let phase3_ms = sw3.elapsed_millis();
    let pass_count = verify_suite_output(label, &p3)?;
    Console::write_line(&format!(
        "[{label}] Phase 3 (suite run): {} 秒 ({pass_count} 件 PASS)",
        format_secs(phase3_ms)
    ));

    let imported_libs = if is_windows {
        let dll = target_base
            .join("debug")
            .join("dotrs_audio_cli_link_probe.dll");
        let tool = resolve_llvm_readobj();
        let audit_out = ProcessStartInfo::new(&tool)
            .arg("--coff-imports")
            .arg(dll.as_str())
            .stdin(Stdio::Null)
            .stdout(Stdio::Piped)
            .stderr(Stdio::Piped)
            .create_no_window(true)
            .output()
            .map_err(|e| format!("[{label}] llvm-readobj 起動失敗: {e}"))?;
        if !audit_out.success() {
            return Err(format!(
                "[{label}] llvm-readobj 失敗: {}",
                String::from_utf8_lossy(&audit_out.stderr)
            ));
        }
        parse_coff_imports(&String::from_utf8_lossy(&audit_out.stdout))
    } else {
        let so = target_base
            .join("debug")
            .join("libdotrs_audio_cli_link_probe.so");
        let audit_out = ProcessStartInfo::new("readelf")
            .arg("-d")
            .arg(so.as_str())
            .env("LC_ALL", "C")
            .stdin(Stdio::Null)
            .stdout(Stdio::Piped)
            .stderr(Stdio::Piped)
            .output()
            .map_err(|e| format!("[{label}] readelf 起動失敗: {e}"))?;
        if !audit_out.success() {
            return Err(format!(
                "[{label}] readelf 失敗: {}",
                String::from_utf8_lossy(&audit_out.stderr)
            ));
        }
        parse_readelf_needed(&String::from_utf8_lossy(&audit_out.stdout))
    };
    check_forbidden_libs(label, &imported_libs, is_windows)?;

    Ok(EnvMetrics {
        label: String::from(label),
        phase1_ms,
        phase2_ms,
        phase3_ms,
        pass_count,
        imported_libs,
    })
}

fn wsl_run_sh(distro: &str, script: &str) -> Result<ProcessOutput, String> {
    ProcessStartInfo::new("wsl.exe")
        .env("WSL_UTF8", "1")
        .arg("-d")
        .arg(distro)
        .arg("--")
        .arg("sh")
        .arg("-lc")
        .arg(script)
        .stdin(Stdio::Null)
        .stdout(Stdio::Piped)
        .stderr(Stdio::Piped)
        .create_no_window(true)
        .output()
        .map_err(|e| format!("wsl.exe '{distro}' 実行失敗: {e}"))
}

fn run_wsl_env(
    distro: &str,
    label: &str,
    repo_root: &PathBuf,
    target_dir: &str,
) -> Result<EnvMetrics, String> {
    Console::write_line(&format!("\n=== [{label}] ビルド・テスト・非リンク監査 ==="));
    let warmup = wsl_run_sh(distro, "true")?;
    if !warmup.success() {
        return Err(format!(
            "[{label}] WSL ディストロ '{distro}' の起動に失敗しました: {}",
            String::from_utf8_lossy(&warmup.stderr)
        ));
    }

    let ws_wsl = windows_path_to_wsl(repo_root.as_str());
    let q_ws = shell_single_quote(&ws_wsl);
    let q_target = shell_single_quote(target_dir);

    let p1_script = format!(
        "export PATH=\"$HOME/.cargo/bin:/usr/local/bin:$PATH\" && cd {q_ws} && CARGO_TARGET_DIR={q_target} cargo build --lib -p dotrs-audio-cli-core -p dotrs-audio-cli-link-probe"
    );
    let sw1 = Stopwatch::start_new();
    let p1 = wsl_run_sh(distro, &p1_script)?;
    let phase1_ms = sw1.elapsed_millis();
    if !p1.success() {
        return Err(format!(
            "[{label}] Phase 1 ビルド失敗:\n{}",
            String::from_utf8_lossy(&p1.stderr)
        ));
    }
    Console::write_line(&format!(
        "[{label}] Phase 1 (lib + link-probe): {} 秒 (上限 5.000 秒)",
        format_secs(phase1_ms)
    ));
    if phase1_ms > MAX_LIB_BUILD_MS {
        return Err(format!(
            "[{label}] Phase 1 ビルド秒数が上限 5.000 秒を超過しました: {} 秒",
            format_secs(phase1_ms)
        ));
    }

    let p2_script = format!(
        "export PATH=\"$HOME/.cargo/bin:/usr/local/bin:$PATH\" && cd {q_ws} && CARGO_TARGET_DIR={q_target} cargo build --bin dotrs-audio-cli -p dotrs-audio-cli --bin dotrs-audio-cli-test-suite -p dotrs-audio-cli-test-suite"
    );
    let sw2 = Stopwatch::start_new();
    let p2 = wsl_run_sh(distro, &p2_script)?;
    let phase2_ms = sw2.elapsed_millis();
    if !p2.success() {
        return Err(format!(
            "[{label}] Phase 2 ビルド失敗:\n{}",
            String::from_utf8_lossy(&p2.stderr)
        ));
    }
    Console::write_line(&format!(
        "[{label}] Phase 2 (cli + suite build): {} 秒",
        format_secs(phase2_ms)
    ));

    let suite_bin = format!(
        "{}/debug/dotrs-audio-cli-test-suite",
        target_dir.trim_end_matches('/')
    );
    let q_suite = shell_single_quote(&suite_bin);
    let sw3 = Stopwatch::start_new();
    let p3 = wsl_run_sh(distro, &format!("exec {q_suite}"))?;
    let phase3_ms = sw3.elapsed_millis();
    let pass_count = verify_suite_output(label, &p3)?;
    Console::write_line(&format!(
        "[{label}] Phase 3 (suite run): {} 秒 ({pass_count} 件 PASS)",
        format_secs(phase3_ms)
    ));

    let so_path = format!(
        "{}/debug/libdotrs_audio_cli_link_probe.so",
        target_dir.trim_end_matches('/')
    );
    let q_so = shell_single_quote(&so_path);
    let audit_out = wsl_run_sh(distro, &format!("LC_ALL=C readelf -d {q_so}"))?;
    if !audit_out.success() {
        return Err(format!(
            "[{label}] readelf 失敗: {}",
            String::from_utf8_lossy(&audit_out.stderr)
        ));
    }
    let imported_libs = parse_readelf_needed(&String::from_utf8_lossy(&audit_out.stdout));
    check_forbidden_libs(label, &imported_libs, false)?;

    Ok(EnvMetrics {
        label: String::from(label),
        phase1_ms,
        phase2_ms,
        phase3_ms,
        pass_count,
        imported_libs,
    })
}

fn print_summary(results: &[EnvMetrics], audit_summary: &audit::SourceAuditSummary) {
    Console::write_line("\n=== 全環境検証・監査サマリー ===");
    for r in results {
        Console::write_line(&format!(
            "  [PASS] {} ({} 件) | P1: {}s | P2: {}s | P3: {}s | libs: {} 件",
            r.label,
            r.pass_count,
            format_secs(r.phase1_ms),
            format_secs(r.phase2_ms),
            format_secs(r.phase3_ms),
            r.imported_libs.len()
        ));
    }
    Console::write_line(&format!(
        "  [PASS] ソース監査: {} ファイル / 最大 .rs {} 行 ({})",
        audit_summary.total_files_checked, audit_summary.max_rs_lines, audit_summary.max_rs_path
    ));
    Console::write_line("\n=== .rs ファイル別行数一覧 ===");
    for (path, lines) in &audit_summary.rs_files {
        Console::write_line(&format!("  {lines:>4} 行 : {path}"));
    }
}

fn run_all() -> Result<(), String> {
    let repo_root = resolve_repo_root()?;
    let audit_summary = audit::run_source_quality_audit(&repo_root)?;
    let mut results: Vec<EnvMetrics> = Vec::new();

    if Environment::is_windows() {
        let cfg = load_wsl_config(&repo_root);
        results.push(run_local_env("Windows MSVC", &repo_root, true)?);
        let deb_label = format!("WSL Debian glibc ({})", cfg.primary_distro);
        results.push(run_wsl_env(
            &cfg.primary_distro,
            &deb_label,
            &repo_root,
            &cfg.debian_target_dir,
        )?);
        let alp_label = format!("WSL Alpine musl ({})", cfg.musl_distro);
        results.push(run_wsl_env(
            &cfg.musl_distro,
            &alp_label,
            &repo_root,
            &cfg.alpine_target_dir,
        )?);
    } else {
        results.push(run_local_env("Linux Native", &repo_root, false)?);
    }

    print_summary(&results, &audit_summary);
    Ok(())
}

fn runner_main() -> i32 {
    match run_all() {
        Ok(()) => 0,
        Err(msg) => {
            Console::write_error_line(&format!("FAIL: {msg}"));
            1
        }
    }
}

dotrs::entry!(runner_main);
