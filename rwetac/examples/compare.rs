use anyhow::{Context, Result, bail};
use clap::Parser;
use std::collections::{BTreeSet, HashMap};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

// Run with cargo run --example compare -- --before ../compiler-construction-unitn

#[derive(Parser, Debug)]
#[command(
    name = "compare",
    about = "Generate an editable HTML before/after diagnostics report"
)]
struct Cli {
    /// Path to baseline compiler binary or Cargo project directory
    #[arg(long)]
    before: Option<PathBuf>,

    /// Path to modified compiler binary or Cargo project directory
    #[arg(long, default_value = ".")]
    after: PathBuf,

    /// Directory containing .eta test files
    #[arg(long, default_value = "tests")]
    tests_dir: PathBuf,

    /// Editable HTML template with {{file:source|before|after}} placeholders
    #[arg(long, default_value = "comparison/template.html")]
    template: PathBuf,

    /// Output HTML file
    #[arg(long, default_value = "comparison/comparison.html")]
    output: PathBuf,

    /// Stage flag passed to both compilers (parse, validate, wtac, codegen, none)
    #[arg(long, default_value = "validate")]
    stage: String,

    /// Skip running `cargo build` when --before or --after is a project directory
    #[arg(long)]
    no_build: bool,

    /// Disable CLICOLOR_FORCE / FORCE_COLOR when running the after compiler
    #[arg(long)]
    no_color: bool,

    /// Overwrite the template file with a fresh scaffold from --tests-dir
    #[arg(long)]
    force_init: bool,
}

fn main() -> Result<()> {
    let args = Cli::parse();

    if args.force_init || !args.template.exists() {
        write_template(&args.template, &args.tests_dir)?;
        println!("Wrote template: {}", args.template.display());
    }

    let template = fs::read_to_string(&args.template)
        .with_context(|| format!("failed to read template {}", args.template.display()))?;

    let placeholders = extract_placeholders(&template);
    let files: BTreeSet<String> = placeholders.iter().map(|(f, _)| f.clone()).collect();

    let after_bin = resolve_binary(&args.after, !args.no_build)?;
    let before_bin = match &args.before {
        Some(p) => Some(resolve_binary(p, !args.no_build)?),
        None => None,
    };

    let stage_arg = match args.stage.as_str() {
        "none" | "" => None,
        other => Some(format!("--{other}")),
    };

    let mut rendered: HashMap<(String, String), String> = HashMap::new();

    for file in &files {
        let path = resolve_test_path(&args.tests_dir, file);
        let src = fs::read_to_string(&path)
            .with_context(|| format!("failed to read test file {}", path.display()))?;
        rendered.insert((file.clone(), "source".into()), format_source(&src));

        let before_html = match &before_bin {
            Some(bin) => {
                let raw = run_compiler(bin, &path, stage_arg.as_deref(), false)?;
                let clean = sanitize_output_paths(&raw, &path, file);
                ansi_to_html(&clean)
            }
            None => escape_html("(pass --before <path> to capture baseline compiler output)"),
        };
        rendered.insert((file.clone(), "before".into()), before_html);

        let after_raw = run_compiler(&after_bin, &path, stage_arg.as_deref(), !args.no_color)?;
        let after_clean = sanitize_output_paths(&after_raw, &path, file);
        rendered.insert((file.clone(), "after".into()), ansi_to_html(&after_clean));
    }

    let mut out = template;
    for (file, kind) in placeholders {
        let token = format!("{{{{{file}:{kind}}}}}");
        if let Some(val) = rendered.get(&(file, kind)) {
            out = out.replace(&token, val);
        }
    }

    if let Some(parent) = args.output.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(&args.output, out)
        .with_context(|| format!("failed to write {}", args.output.display()))?;

    println!("Generated {}", args.output.display());
    Ok(())
}

fn resolve_binary(path: &Path, allow_build: bool) -> Result<PathBuf> {
    if path.is_file() {
        return Ok(path.to_path_buf());
    }

    if path.is_dir() && path.join("Cargo.toml").exists() {
        let bin_name = format!("rwetac{}", env::consts::EXE_SUFFIX);
        let bin_path = path.join("target").join("debug").join(&bin_name);
        if allow_build || !bin_path.exists() {
            let status = Command::new("cargo")
                .args(["build", "--bin", "rwetac"])
                .current_dir(path)
                .status()
                .with_context(|| format!("failed to run cargo build in {}", path.display()))?;
            if !status.success() {
                bail!("cargo build failed in {}", path.display());
            }
        }
        if bin_path.exists() {
            return Ok(bin_path);
        }
        bail!("expected binary not found at {}", bin_path.display());
    }

    bail!(
        "path {} is neither a compiler binary nor a Cargo project",
        path.display()
    );
}

fn resolve_test_path(tests_dir: &Path, name: &str) -> PathBuf {
    let direct = Path::new(name);
    if direct.exists() {
        direct.to_path_buf()
    } else {
        tests_dir.join(name)
    }
}

fn run_compiler(
    bin: &Path,
    file: &Path,
    stage_arg: Option<&str>,
    force_color: bool,
) -> Result<String> {
    let mut cmd = Command::new(bin);
    if let Some(flag) = stage_arg {
        cmd.arg(flag);
    }
    cmd.arg(file);

    if force_color {
        cmd.env("CLICOLOR_FORCE", "1").env("FORCE_COLOR", "1");
    } else {
        cmd.env("NO_COLOR", "1")
            .env_remove("CLICOLOR_FORCE")
            .env_remove("FORCE_COLOR");
    }

    let output = cmd
        .output()
        .with_context(|| format!("failed to run {}", bin.display()))?;

    let stdout = normalize_newlines(&String::from_utf8_lossy(&output.stdout));
    let stderr = normalize_newlines(&String::from_utf8_lossy(&output.stderr));

    let combined = match (stdout.trim().is_empty(), stderr.trim().is_empty()) {
        (true, true) => {
            if output.status.success() {
                "(no errors)".to_string()
            } else {
                format!("(exited with status {})", output.status)
            }
        }
        (false, true) => stdout.trim_end_matches('\n').to_string(),
        (true, false) => stderr.trim_end_matches('\n').to_string(),
        (false, false) => format!(
            "{}\n{}",
            stdout.trim_end_matches('\n'),
            stderr.trim_end_matches('\n')
        ),
    };

    Ok(combined)
}

fn normalize_newlines(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

/// Strip any local filesystem path prefix from compiler output so the HTML
/// never exposes machine-specific directories (only the test file name).
fn sanitize_output_paths(output: &str, path: &Path, file: &str) -> String {
    let mut cleaned = output.to_string();
    let display_name = Path::new(file)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(file);

    let mut candidates = Vec::new();
    if let Ok(canon) = fs::canonicalize(path) {
        let s = canon.display().to_string();
        if let Some(stripped) = s.strip_prefix(r"\\?\") {
            candidates.push(stripped.to_string());
        }
        candidates.push(s);
    }
    candidates.push(path.display().to_string());

    // Replace longer forms (escaped backslashes, raw backslashes, forward slashes) first.
    let mut patterns = Vec::new();
    for cand in candidates {
        let escaped = cand.replace('\\', r"\\");
        let fwd = cand.replace('\\', "/");
        patterns.push(escaped);
        patterns.push(cand);
        patterns.push(fwd);
    }
    patterns.sort_by(|a, b| b.len().cmp(&a.len()));
    patterns.dedup();

    for pat in patterns {
        if !pat.is_empty() && pat != display_name {
            cleaned = cleaned.replace(&pat, display_name);
        }
    }

    cleaned
}

fn extract_placeholders(template: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        let after_start = &rest[start + 2..];
        let Some(end) = after_start.find("}}") else {
            break;
        };
        let inner = after_start[..end].trim();
        if let Some((file, kind)) = inner.rsplit_once(':')
            && matches!(kind, "source" | "before" | "after")
        {
            found.push((file.to_string(), kind.to_string()));
        }
        rest = &after_start[end + 2..];
    }
    found
}

fn format_source(src: &str) -> String {
    let normalized = normalize_newlines(src);
    let lines: Vec<&str> = normalized.lines().collect();
    let width = lines.len().max(1).to_string().len();

    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&format!(
            "<span class=\"ln\">{:>width$}</span> {}",
            i + 1,
            escape_html(line),
            width = width
        ));
    }
    out
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

#[derive(Default, Clone, PartialEq, Eq)]
struct AnsiStyle {
    fg: Option<String>,
    bg: Option<String>,
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
}

impl AnsiStyle {
    fn is_empty(&self) -> bool {
        self.fg.is_none()
            && self.bg.is_none()
            && !self.bold
            && !self.dim
            && !self.italic
            && !self.underline
    }

    fn to_css(&self) -> String {
        let mut parts = Vec::new();
        if let Some(fg) = &self.fg {
            parts.push(format!("color:{fg}"));
        }
        if let Some(bg) = &self.bg {
            parts.push(format!("background:{bg}"));
        }
        if self.bold {
            parts.push("font-weight:700".into());
        }
        if self.dim {
            parts.push("opacity:0.7".into());
        }
        if self.italic {
            parts.push("font-style:italic".into());
        }
        if self.underline {
            parts.push("text-decoration:underline".into());
        }
        parts.join(";")
    }
}

fn ansi_to_html(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut style = AnsiStyle::default();
    let mut span_open = false;
    let mut out = String::with_capacity(input.len());

    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            let seq_start = i + 2;
            let mut j = seq_start;
            while j < bytes.len() && !(0x40..=0x7e).contains(&bytes[j]) {
                j += 1;
            }
            if j < bytes.len() {
                let cmd = bytes[j];
                if cmd == b'm' {
                    let params = &input[seq_start..j];
                    let prev = style.clone();
                    apply_sgr(&mut style, params);
                    if style != prev {
                        if span_open {
                            out.push_str("</span>");
                            span_open = false;
                        }
                        if !style.is_empty() {
                            out.push_str(&format!("<span style=\"{}\">", style.to_css()));
                            span_open = true;
                        }
                    }
                }
                i = j + 1;
                continue;
            }
        }

        let ch = input[i..].chars().next().unwrap();
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
        i += ch.len_utf8();
    }

    if span_open {
        out.push_str("</span>");
    }
    out
}

fn apply_sgr(style: &mut AnsiStyle, params: &str) {
    if params.is_empty() {
        *style = AnsiStyle::default();
        return;
    }

    let codes: Vec<u16> = params
        .split(';')
        .map(|p| p.parse::<u16>().unwrap_or(0))
        .collect();

    let mut idx = 0;
    while idx < codes.len() {
        match codes[idx] {
            0 => *style = AnsiStyle::default(),
            1 => style.bold = true,
            2 => style.dim = true,
            3 => style.italic = true,
            4 => style.underline = true,
            22 => {
                style.bold = false;
                style.dim = false;
            }
            23 => style.italic = false,
            24 => style.underline = false,
            30..=37 => style.fg = Some(basic_color(codes[idx] - 30, false).into()),
            39 => style.fg = None,
            40..=47 => style.bg = Some(basic_color(codes[idx] - 40, false).into()),
            49 => style.bg = None,
            90..=97 => style.fg = Some(basic_color(codes[idx] - 90, true).into()),
            100..=107 => style.bg = Some(basic_color(codes[idx] - 100, true).into()),
            38 | 48 => {
                let is_fg = codes[idx] == 38;
                if idx + 2 < codes.len() && codes[idx + 1] == 5 {
                    let c = xterm_256_color(codes[idx + 2] as u8);
                    if is_fg {
                        style.fg = Some(c);
                    } else {
                        style.bg = Some(c);
                    }
                    idx += 2;
                } else if idx + 4 < codes.len() && codes[idx + 1] == 2 {
                    let c = format!(
                        "rgb({},{},{})",
                        codes[idx + 2],
                        codes[idx + 3],
                        codes[idx + 4]
                    );
                    if is_fg {
                        style.fg = Some(c);
                    } else {
                        style.bg = Some(c);
                    }
                    idx += 4;
                }
            }
            _ => {}
        }
        idx += 1;
    }
}

fn basic_color(idx: u16, bright: bool) -> &'static str {
    match (idx, bright) {
        (0, false) => "#4c566a",
        (1, false) => "#f7768e",
        (2, false) => "#9ece6a",
        (3, false) => "#e0af68",
        (4, false) => "#7aa2f7",
        (5, false) => "#bb9af7",
        (6, false) => "#7dcfff",
        (7, false) => "#c0caf5",
        (0, true) => "#6b7280",
        (1, true) => "#ff7a93",
        (2, true) => "#b9f27c",
        (3, true) => "#ff9e64",
        (4, true) => "#7da6ff",
        (5, true) => "#c099ff",
        (6, true) => "#89ddff",
        _ => "#ffffff",
    }
}

fn xterm_256_color(n: u8) -> String {
    match n {
        0..=7 => basic_color(n as u16, false).into(),
        8..=15 => basic_color((n - 8) as u16, true).into(),
        16..=231 => {
            let v = n - 16;
            let comp = |c: u8| if c == 0 { 0 } else { 55 + c * 40 };
            format!(
                "rgb({},{},{})",
                comp(v / 36),
                comp((v % 36) / 6),
                comp(v % 6)
            )
        }
        _ => {
            let g = 8 + (n - 232) * 10;
            format!("rgb({g},{g},{g})")
        }
    }
}

fn write_template(template_path: &Path, tests_dir: &Path) -> Result<()> {
    let mut files = Vec::new();
    if tests_dir.is_dir() {
        for entry in fs::read_dir(tests_dir)? {
            let path = entry?.path();
            if path.extension().and_then(|e| e.to_str()) == Some("eta")
                && let Some(name) = path.file_name().and_then(|n| n.to_str())
            {
                files.push(name.to_string());
            }
        }
    }
    files.sort();

    let mut sections = String::new();
    for (idx, file) in files.iter().enumerate() {
        sections.push_str(&format!(
            r#"
    <section class="case">
      <h2>{num}. <code>{file}</code></h2>
      <p class="desc">TODO: describe what error(s) this program tests.</p>

      <div class="block">
        <div class="label">Source</div>
        <pre class="code">{{{{{file}:source}}}}</pre>
      </div>

      <div class="block">
        <div class="label before">Before (class compiler)</div>
        <pre class="term">{{{{{file}:before}}}}</pre>
      </div>

      <div class="block">
        <div class="label after">After (our compiler)</div>
        <pre class="term">{{{{{file}:after}}}}</pre>
      </div>
    </section>
"#,
            num = idx + 1,
            file = file
        ));
    }

    let html = format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Assignment 2 - Diagnostics Comparison</title>
  <style>
    :root {{
      --bg: #ffffff;
      --fg: #1f2328;
      --muted: #59636e;
      --border: #d0d7de;
      --code-bg: #f6f8fa;
      --term-bg: #1a1b26;
      --term-fg: #c0caf5;
    }}
    * {{ box-sizing: border-box; }}
    body {{
      font-family: system-ui, -apple-system, Segoe UI, Roboto, sans-serif;
      font-size: 13px;
      color: var(--fg);
      background: var(--bg);
      max-width: 960px;
      margin: 1.25rem auto;
      padding: 0 1rem;
      line-height: 1.35;
    }}
    header {{
      border-bottom: 1px solid var(--border);
      padding-bottom: 0.5rem;
      margin-bottom: 1rem;
    }}
    h1 {{ margin: 0 0 0.15rem; font-size: 1.3rem; }}
    h2 {{ margin: 0 0 0.25rem; font-size: 0.98rem; }}
    .subtitle, .desc {{
      color: var(--muted);
      margin: 0 0 0.5rem;
      font-size: 0.8rem;
      line-height: 1.3;
    }}
    .case {{
      margin-bottom: 1.4rem;
      padding-bottom: 1rem;
      border-bottom: 1px solid var(--border);
      break-inside: avoid;
    }}
    .block {{ margin-bottom: 0.45rem; }}
    .label {{
      font-size: 0.66rem;
      font-weight: 600;
      text-transform: uppercase;
      letter-spacing: 0.04em;
      color: var(--muted);
      margin-bottom: 0.15rem;
    }}
    .label.before {{ color: #b45309; }}
    .label.after {{ color: #15803d; }}
    pre {{
      margin: 0;
      padding: 0.45rem 0.6rem;
      border-radius: 5px;
      overflow-x: auto;
      font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
      font-size: 0.7rem;
      line-height: 1.28;
      white-space: pre-wrap;
      word-break: break-word;
    }}
    pre.code {{
      background: var(--code-bg);
      border: 1px solid var(--border);
    }}
    pre.term {{
      background: var(--term-bg);
      color: var(--term-fg);
    }}
    .ln {{
      color: #8b949e;
      user-select: none;
      margin-right: 0.5rem;
    }}
    @page {{
      size: A4 portrait;
      margin: 0;
      @top-left {{ content: none; }}
      @top-center {{ content: none; }}
      @top-right {{ content: none; }}
      @bottom-left {{ content: none; }}
      @bottom-center {{ content: none; }}
      @bottom-right {{ content: none; }}
    }}
    @media print {{
      body {{
        max-width: none;
        margin: 0;
        padding: 0 9mm;
        font-size: 8.5pt;
        line-height: 1.25;
      }}
      header {{
        padding-top: 7mm;
        padding-bottom: 0.3rem;
        margin-bottom: 0.45rem;
      }}
      h1 {{ font-size: 11pt; margin: 0 0 0.1rem; }}
      h2 {{ font-size: 9pt; margin: 0 0 0.15rem; }}
      .subtitle, .desc {{
        font-size: 7.4pt;
        line-height: 1.22;
        margin: 0 0 0.3rem;
      }}
      .case {{
        margin: 0;
        padding: 0 0 6mm;
        border-bottom: none;
        break-inside: avoid;
        page-break-inside: avoid;
      }}
      .case + .case {{
        break-before: page;
        page-break-before: always;
        padding-top: 7mm;
      }}
      .block {{ margin-bottom: 0.28rem; }}
      .label {{ font-size: 6.2pt; margin-bottom: 0.1rem; }}
      pre {{
        padding: 0.25rem 0.45rem;
        border-radius: 3px;
        font-size: 6.2pt;
        line-height: 1.18;
      }}
      pre.code, pre.term {{
        -webkit-print-color-adjust: exact;
        print-color-adjust: exact;
      }}
    }}
  </style>
</head>
<body>
  <header>
    <h1>Assignment 2: Better Diagnostics</h1>
    <p class="subtitle">Before-and-after comparison across broken Eta programs.</p>
  </header>
  <main>{sections}
  </main>
</body>
</html>
"#
    );

    if let Some(parent) = template_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(template_path, html)
        .with_context(|| format!("failed to write template {}", template_path.display()))?;
    Ok(())
}
