mod attention;
mod quotes;
mod similar;
use std::ffi::OsString;
use std::process::{Command, Stdio};

#[derive(Clone, clap::ValueEnum)]
pub enum Tool {
    /// Search ZIP filenames and text from stdin. Use --names-only to skip member contents.
    Archive,
    /// Inspect directed public evidence and attention snapshots from JSONL stdin.
    Attention,
    /// Search offline torrent or cached snapshot names from a piped JSON request.
    Inventory,
    /// Check stdin for possible disclosure. Use --jsonl for JSON Lines. Reports counts, line numbers and warning categories.
    Audit,
    /// Read research cards with show or gaps. Collect report text with report.
    Board,
    /// Match an image inside a PDF or EPUB. Needs NumPy, OpenCV and Poppler for PDF.
    Book,
    /// Export a page, crop, OCR or ruled table. Needs Pillow and optional Tesseract.
    Capture,
    /// Collect stdin as a private JSON Lines file. Also available as lss collect.
    Dataset,
    /// Check piped dataset rows for gaps, duplicates and train/test overlap.
    Coverage,
    /// Save and search public responses or local files offline. Requires Python 3.11+ and SQLite FTS5.
    Evidence,
    /// Index, find and extract audio or video. See events models for pinned weights.
    Events,
    /// Count recurring phrases in approved public feedback. Pipe a group definition then JSONL.
    Feedback,
    /// Find family and associate leads. Pipe a JSON name request line followed by CSV.
    Genealogy,
    /// Inspect unverified AI disclosures on stdin. Choose jpeg, png, docx or text.
    Generation,
    /// Track small motion in MP4 START_MS END_MS with OpenCV and FFmpeg.
    Motion,
    /// Search STL faces, byte offsets and bounding boxes from binary stdin.
    Mesh,
    /// Find literal mentions in approved public exports. Use --export to include matching fields.
    Mentions,
    /// Inspect csv FILE COLUMN, python FILE or stl FILE [--near X Y Z].
    Inspect,
    /// Run diff, integrate, series or factor on an expression in x with SymPy.
    Math,
    /// Reverse match a photo against local references on JSON stdin. Needs Pillow, NumPy and OpenCV.
    Photo,
    /// Offline GPS. Use index, index-geojson, index-gpx or index-kml, then find or stream. Also roads/route and trails/trail.
    /// Use clues on Unix to look up nearby names without a starting position.
    Places,
    /// Keep private offline copies on Unix. Use DIR status, plan FILE, save FILE or verify SHA256.
    Preserve,
    /// Compare site claims, inspect --history SHA256 or verify and --copy SHA256 DEST from stdin.
    Provenance,
    /// Find shared words offline. Pipe {"query":"...","min_words":6} then {"text":"..."} per source.
    Quotes,
    /// Search alternate handwriting readings of the same scan on stdin.
    Readings,
    /// Find similar passages in offline JSONL. Pipe a text pointer and threshold (50 to 100, default 80), then records.
    Similar,
    /// Rank JSONL passages for piped questions offline on Unix. Use semantic models for pins.
    Semantic,
    /// Filter CSV or TSV by column. Pipe a JSON request line followed by the table.
    Table,
    /// Offline session summaries. Pipe JSONL to index DB or one JSON search to find DB.
    Traces,
    /// Search GEDCOM or GEDZIP stdin for a name or --record @ID@. Use --map for recorded places.
    Tree,
}

pub fn error() -> i32 {
    println!(r#"{{"error":"Check lss local --help and LSS_LOCAL_PYTHON (Python 3.11+)"}}"#);
    2
}

// The executable selects the source. User arguments start after both fixed values.
// -I excludes the current directory, user site and PYTHONPATH from module lookup.
const START: &str = r#"
import sys
program = sys.argv.pop(1)
sys.argv[0] = 'lss local ' + sys.argv.pop(1)
try:
    exec(compile(program, '<local>', 'exec'))
except SystemExit as e:
    if sys.argv[0] == 'lss local evidence' or not e.code or (isinstance(e.code, int) and sys.argv[0] != 'lss local book'):
        raise
except Exception:
    pass
else:
    sys.exit(0)
if sys.argv[0] == 'lss local evidence':
    sys.exit('Check local inputs and Python 3.11+ with SQLite FTS5.')
print('{"error":"Check local inputs, optional packages and docs/local.md"}')
sys.exit(2)
"#;

// Windows limits the whole command line to 32,767 UTF-16 units, including quoting.
// Pass large embedded sources in two child-only variables and keep stdin for data.
#[cfg(any(windows, test))]
fn windows_program<'a>(cmd: &mut Command, tool: &Tool, program: &'a str) -> &'a str {
    if matches!(tool, Tool::Evidence | Tool::Provenance) {
        let (first, last) = program.split_at(program.floor_char_boundary(program.len() / 2));
        cmd.env("LSS_INDEX_A", first).env("LSS_INDEX_B", last);
        "import os; exec(os.environ.pop('LSS_INDEX_A') + os.environ.pop('LSS_INDEX_B'))"
    } else {
        program
    }
}

pub fn run(tool: &Tool, args: &[OsString]) -> i32 {
    use clap::ValueEnum;
    const TREE: &str = concat!(
        include_str!("local/zip_input.py"),
        include_str!("local/tree.py")
    );
    const PLACES: &str = include_str!("local/places.py");
    #[cfg(unix)]
    let import;
    let program = match tool {
        Tool::Attention => return attention::run(args),
        Tool::Quotes => return quotes::run(args),
        Tool::Similar => return similar::run(args),
        Tool::Semantic => include_str!("local/semantic.py"),
        Tool::Board => include_str!("../../../scripts/lss-board"),
        Tool::Book => include_str!("../../../scripts/lss-figures"),
        // Load the book tool as a module for its bounded file reader and SIFT features.
        Tool::Photo => concat!(
            "__name__ = 'lss_figures'\n",
            include_str!("../../../scripts/lss-figures"),
            "\n",
            include_str!("local/photo.py")
        ),
        Tool::Capture => include_str!("local/capture.py"),
        // Embed only the needed definitions to stay within the Windows command line limit.
        #[cfg(unix)]
        Tool::Dataset => concat!(
            include_str!("local/links.py"),
            "\n",
            include_str!("local/collect.py"),
            "\n",
            include_str!("local/dataset.py")
        ),
        #[cfg(not(unix))]
        Tool::Dataset => concat!(
            include_str!("local/collect.py"),
            "\n",
            include_str!("local/dataset.py")
        ),
        Tool::Coverage => concat!(
            include_str!("local/coverage.py"),
            "\n",
            include_str!("local/dataset.py")
        ),
        Tool::Table => concat!(
            include_str!("local/table_dates.py"),
            "\n",
            include_str!("local/dataset.py")
        ),
        Tool::Evidence => include_str!("../../../scripts/lss-evidence"),
        Tool::Events => include_str!("local/events.py"),
        Tool::Feedback => include_str!("local/feedback.py"),
        Tool::Genealogy => include_str!("local/genealogy.py"),
        Tool::Generation => concat!(
            include_str!("local/zip_input.py"),
            include_str!("local/generation.py")
        ),
        Tool::Motion => include_str!("local/motion.py"),
        Tool::Mesh => include_str!("local/mesh.py"),
        Tool::Mentions => include_str!("local/mentions.py"),
        Tool::Inspect => include_str!("local/inspect_data.py"),
        Tool::Math => include_str!("local/calculus.py"),
        Tool::Readings => include_str!("local/readings.py"),
        Tool::Preserve => include_str!("local/preserve.py"),
        Tool::Provenance => include_str!("local/provenance.py"),
        Tool::Audit | Tool::Traces => include_str!("local/traces.py"),
        Tool::Tree => TREE,
        // Only these two Unix imports need the GEDCOM reader in addition to SQLite.
        #[cfg(unix)]
        Tool::Places
            if args
                .first()
                .is_some_and(|op| op == "index-tree" || op == "index-registers") =>
        {
            import = format!("{TREE}\n{PLACES}");
            &import
        }
        #[cfg(unix)]
        Tool::Places if args.first().is_some_and(|op| op == "clues") => {
            concat!(
                include_str!("local/place_clues.py"),
                include_str!("local/places.py")
            )
        }
        Tool::Places => PLACES,
        Tool::Inventory => include_str!("local/inventory.py"),
        Tool::Archive => concat!(
            include_str!("local/zip_input.py"),
            include_str!("local/archive.py")
        ),
    };
    let runtime = matches!(tool, Tool::Events | Tool::Math | Tool::Semantic)
        .then(|| std::env::var_os("LSS_MEDIA_PYTHON"))
        .flatten()
        .or_else(|| std::env::var_os("LSS_LOCAL_PYTHON"))
        .unwrap_or_else(|| "python3".into());
    // Clap forwards everything after the first positional, including the global JSON flag.
    let args = match args {
        [rest @ .., last] if last == "--json" && !rest.iter().any(|a| a == "--") => rest,
        args => args,
    };
    let mut cmd = Command::new(runtime);
    #[cfg(windows)]
    let program = windows_program(&mut cmd, tool, program);
    if matches!(
        tool,
        Tool::Coverage | Tool::Feedback | Tool::Evidence | Tool::Semantic | Tool::Inventory
    ) {
        cmd.arg("-B");
    }
    cmd.args([
        "-I",
        "-c",
        START,
        program,
        tool.to_possible_value().unwrap().get_name(),
    ])
    .args(args)
    .env_remove("FFREPORT")
    .stdin(
        if matches!(
            tool,
            Tool::Places
                | Tool::Photo
                | Tool::Archive
                | Tool::Inventory
                | Tool::Audit
                | Tool::Generation
                | Tool::Genealogy
                | Tool::Traces
                | Tool::Tree
                | Tool::Mentions
                | Tool::Provenance
                | Tool::Readings
                | Tool::Mesh
                | Tool::Dataset
                | Tool::Coverage
                | Tool::Feedback
                | Tool::Semantic
                | Tool::Table
        ) {
            Stdio::inherit()
        } else {
            Stdio::null()
        },
    )
    .stderr(Stdio::null());
    // Board and evidence stdout can be datasets. Keep its sanitized diagnostics separate.
    if matches!(tool, Tool::Board | Tool::Evidence) {
        cmd.stdin(Stdio::inherit()).stderr(Stdio::inherit());
    }
    // Keep one PID so the client deadline also stops the interpreter.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let _ = cmd.exec();
    }
    #[cfg(not(unix))]
    if let Ok(status) = cmd.status() {
        return status.code().unwrap_or(2);
    }
    if matches!(tool, Tool::Board | Tool::Evidence) {
        eprintln!("Check LSS_LOCAL_PYTHON and Python 3.11+.");
        return 2;
    }
    error()
}

#[cfg(all(test, unix))]
#[test]
fn evidence_startup_error_stays_off_stdout() {
    let result = Command::new("python3")
        .args([
            "-I",
            "-c",
            START,
            "import sys; sys.modules['sqlite3'] = None; import sqlite3",
            "evidence",
        ])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    assert!(String::from_utf8_lossy(&result.stderr).contains("SQLite FTS5"));
}

#[test]
fn windows_provenance_keeps_large_source_off_argv_and_reads_stdin() {
    use std::io::Write;

    let source = format!(
        "import os, sys\r\ntext = '{}'\r\nassert len(text) == 35000\r\n\
         assert 'LSS_INDEX_A' not in os.environ and 'LSS_INDEX_B' not in os.environ\r\n\
         print(sys.argv[1], sys.stdin.read())",
        "x".repeat(35_000)
    );
    let runtime = std::env::var_os("LSS_LOCAL_PYTHON").unwrap_or_else(|| "python3".into());
    let mut cmd = Command::new(&runtime);
    let program = windows_program(&mut cmd, &Tool::Provenance, &source);
    let mut control = Command::new(&runtime);
    assert_eq!(windows_program(&mut control, &Tool::Audit, &source), source);
    assert_eq!(
        windows_program(&mut control, &Tool::Evidence, &source),
        program
    );
    assert!(program.len() < 256);
    let mut child = cmd
        .args(["-I", "-c", START, program, "provenance", "--history"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"record").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        "--history record"
    );
}
