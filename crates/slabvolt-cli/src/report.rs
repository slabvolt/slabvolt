//! Machine-readable JSON and JUnit XML reports for CI (#216).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use slabvolt_analog::Waveforms;
use slabvolt_analog::results::AcResult;
use slabvolt_circuit::CircuitError;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Format {
    #[default]
    Text,
    Json,
}

impl Format {
    pub fn parse(value: Option<&String>) -> Result<Self, String> {
        match value.map(String::as_str) {
            Some("text") => Ok(Self::Text),
            Some("json") => Ok(Self::Json),
            Some(other) => Err(format!("unknown --format '{other}' (expected text or json)")),
            None => Err("--format needs text or json".into()),
        }
    }
}

pub fn junit_path(value: Option<&String>) -> Result<PathBuf, String> {
    match value {
        Some(v) if !v.is_empty() => Ok(PathBuf::from(v)),
        _ => Err("--junit needs a file name".into()),
    }
}

#[derive(Debug, Default)]
pub enum Json {
    #[default]
    Null,
    Number(String),
    Str(String),
    Array(Vec<Json>),
    Object(Vec<(&'static str, Json)>),
}

impl Json {
    pub fn num(v: f64) -> Self {
        if v.is_finite() {
            Self::Number(format!("{v:?}"))
        } else {
            Self::Null
        }
    }

    pub fn obj(fields: Vec<(&'static str, Json)>) -> Self {
        Self::Object(fields)
    }

    pub fn opt<T>(v: Option<T>, f: impl FnOnce(T) -> Self) -> Self {
        v.map_or(Self::Null, f)
    }

    pub fn strings<'a>(v: impl IntoIterator<Item = &'a String>) -> Self {
        Self::Array(v.into_iter().map(|s| Self::from(s.as_str())).collect())
    }

    pub fn render(&self) -> String {
        let mut out = String::new();
        self.write(&mut out, 0, true);
        out.push('\n');
        out
    }

    fn write(&self, out: &mut String, depth: usize, pretty: bool) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Number(n) => out.push_str(n),
            Self::Str(s) => {
                out.push('"');
                for c in s.chars() {
                    match c {
                        '"' => out.push_str("\\\""),
                        '\\' => out.push_str("\\\\"),
                        '\n' => out.push_str("\\n"),
                        '\r' => out.push_str("\\r"),
                        '\t' => out.push_str("\\t"),
                        c if c < ' ' => {
                            let _ = write!(out, "\\u{:04x}", c as u32);
                        }
                        c => out.push(c),
                    }
                }
                out.push('"');
            }
            Self::Array(a) => {
                out.push('[');
                for (i, v) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    if pretty {
                        newline(out, depth + 1);
                    }
                    v.write(out, depth + 1, pretty);
                }
                if pretty && !a.is_empty() {
                    newline(out, depth);
                }
                out.push(']');
            }
            Self::Object(o) => {
                out.push('{');
                for (i, (k, v)) in o.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    if pretty {
                        newline(out, depth + 1);
                    }
                    let _ = write!(out, "\"{k}\":");
                    if pretty {
                        out.push(' ');
                    }
                    // Keep sample arrays compact: a long simulation has many rows.
                    let nested = pretty && !matches!(*k, "rows" | "columns" | "components" | "nets");
                    v.write(out, depth + 1, nested);
                }
                if pretty && !o.is_empty() {
                    newline(out, depth);
                }
                out.push('}');
            }
        }
    }
}

fn newline(out: &mut String, depth: usize) {
    out.push('\n');
    for _ in 0..depth {
        out.push_str("  ");
    }
}

impl From<&str> for Json {
    fn from(s: &str) -> Self {
        Self::Str(s.to_owned())
    }
}

impl From<String> for Json {
    fn from(s: String) -> Self {
        Self::Str(s)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Diagnostic {
    pub line: Option<usize>,
    pub column: Option<usize>,
    pub code: &'static str,
    pub message: String,
    pub components: Vec<String>,
    pub nets: Vec<String>,
    pub citation: Option<String>,
}

impl Diagnostic {
    pub fn general(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            ..Self::default()
        }
    }

    pub fn circuit(e: &CircuitError) -> Self {
        let mut d = Self::general("circuit.schema", e.message.clone());
        if e.line > 0 {
            d.line = Some(e.line);
            d.column = Some(e.column);
        }
        d
    }

    pub fn locate(mut self, src: &str, span: std::ops::Range<usize>) -> Self {
        let e = CircuitError::at(src, span, "");
        self.line = Some(e.line);
        self.column = Some(e.column);
        self
    }

    pub fn json(&self) -> Json {
        let pos = |p: usize| Json::Number(p.to_string());
        Json::obj(vec![
            ("line", Json::opt(self.line, pos)),
            ("column", Json::opt(self.column, pos)),
            ("code", self.code.into()),
            ("rule", self.code.into()),
            ("message", self.message.as_str().into()),
            ("components", Json::strings(&self.components)),
            ("nets", Json::strings(&self.nets)),
            ("citation", Json::opt(self.citation.as_deref(), Json::from)),
        ])
    }

    fn describe(&self, file: &str) -> String {
        let position = match (self.line, self.column) {
            (Some(l), Some(c)) => format!("{l}:{c}: "),
            _ => String::new(),
        };
        format!("{file}: {position}[{}] {}", self.code, self.message)
    }
}

pub fn diagnostics_json(d: &[Diagnostic]) -> Json {
    Json::Array(d.iter().map(Diagnostic::json).collect())
}

#[derive(Debug, Default)]
pub struct FileReport {
    pub file: String,
    pub failed: bool,
    pub errors: Vec<Diagnostic>,
    pub warnings: Vec<Diagnostic>,
    pub info: Vec<Diagnostic>,
    pub elapsed: Duration,
}

impl FileReport {
    pub fn new(path: &Path) -> Self {
        Self {
            file: path.display().to_string(),
            ..Self::default()
        }
    }

    pub fn status(&self) -> &'static str {
        if self.failed { "error" } else { "ok" }
    }

    pub fn check_json(&self) -> Json {
        Json::obj(vec![
            ("file", self.file.as_str().into()),
            ("status", self.status().into()),
            ("errors", diagnostics_json(&self.errors)),
            ("warnings", diagnostics_json(&self.warnings)),
            ("info", diagnostics_json(&self.info)),
        ])
    }
}

#[derive(Debug, Default)]
pub struct RunReport {
    pub result: FileReport,
    pub readings: Vec<Json>,
    pub stopped: bool,
    /// Collect readings only for JSON; JUnit needs just the diagnostics.
    pub json: bool,
    pub conflict: bool,
}

impl RunReport {
    pub fn new(file: &Path, format: Format) -> Self {
        Self {
            result: FileReport::new(file),
            json: format == Format::Json,
            ..Self::default()
        }
    }

    pub fn warn(&mut self, warning: String) {
        eprintln!("warning: {warning}");
        self.result.warnings.push(Diagnostic::general("run.warning", warning));
    }

    pub fn waves(&mut self, analysis: &str, w: &Waveforms) {
        if self.json {
            let mut columns = Vec::with_capacity(w.names.len() + 1);
            columns.push(Json::from(w.x_name.as_str()));
            columns.extend(w.names.iter().map(|n| Json::from(n.as_str())));
            let rows =
                w.x.iter()
                    .enumerate()
                    .map(|(k, x)| {
                        let mut row = Vec::with_capacity(w.columns.len() + 1);
                        row.push(Json::num(*x));
                        row.extend(w.columns.iter().map(|c| Json::num(c[k])));
                        Json::Array(row)
                    })
                    .collect();
            self.readings.push(table(analysis, columns, rows));
        }
    }

    pub fn op(&mut self, op: &slabvolt_analog::OpPoint) {
        if self.json {
            let columns = op.names.iter().map(|n| Json::from(n.as_str())).collect();
            let row = Json::Array(op.values.iter().map(|v| Json::num(*v)).collect());
            self.readings.push(table("op", columns, vec![row]));
        }
    }

    pub fn ac(&mut self, ac: &AcResult) {
        if self.json {
            let mut columns = vec![Json::from("frequency")];
            for n in &ac.names {
                columns.push(format!("mag({n})").into());
                columns.push(format!("ph({n})").into());
            }
            let rows = ac
                .freq
                .iter()
                .enumerate()
                .map(|(k, f)| {
                    let mut row = vec![Json::num(*f)];
                    for (re, im) in ac.re.iter().zip(&ac.im) {
                        row.push(Json::num(re[k].hypot(im[k])));
                        row.push(Json::num(im[k].atan2(re[k]).to_degrees()));
                    }
                    Json::Array(row)
                })
                .collect();
            self.readings.push(table("ac", columns, rows));
        }
    }

    pub fn render(self) -> String {
        let r = self.result;
        let reason = if !r.failed {
            "completed"
        } else if self.stopped {
            "stopped"
        } else {
            "error"
        };
        Json::obj(vec![
            ("schema_version", schema_version()),
            ("file", r.file.into()),
            ("status", if r.failed { "error" } else { "ok" }.into()),
            ("exit_reason", reason.into()),
            ("readings", Json::Array(self.readings)),
            ("errors", diagnostics_json(&r.errors)),
            ("warnings", diagnostics_json(&r.warnings)),
        ])
        .render()
    }
}

fn table(analysis: &str, columns: Vec<Json>, rows: Vec<Json>) -> Json {
    Json::obj(vec![
        ("analysis", analysis.into()),
        ("columns", Json::Array(columns)),
        ("rows", Json::Array(rows)),
    ])
}

pub fn schema_version() -> Json {
    // Bump only for incompatible changes to the JSON output.
    Json::Number("1".into())
}

/// Refuse to overwrite an input or another output with the JUnit report.
pub fn guard_junit<'a>(junit: Option<&Path>, others: impl IntoIterator<Item = &'a Path>) -> Result<(), String> {
    let Some(junit) = junit else {
        return Ok(());
    };
    let target = normalized(junit);
    for other in others {
        if normalized(other) == target || same_existing(junit, other) {
            return Err(format!(
                "--junit '{}' would overwrite the input or output file '{}'",
                junit.display(),
                other.display()
            ));
        }
    }
    Ok(())
}

fn normalized(p: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(p) {
        return c;
    }
    let parent = p
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    match (std::fs::canonicalize(parent), p.file_name()) {
        (Ok(parent), Some(name)) => parent.join(name),
        _ => std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()),
    }
}

#[cfg(unix)]
fn same_existing(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn same_existing(_a: &Path, _b: &Path) -> bool {
    false
}

fn xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' => out.push_str("&#9;"),
            c if (c < ' ') || c == '\u{fffe}' || c == '\u{ffff}' => out.push('\u{fffd}'),
            c => out.push(c),
        }
    }
    out
}

/// Write one JUnit test case per checked or simulated file.
pub fn write_junit(path: &Path, command: &str, files: &[FileReport], total: Duration) -> Result<(), String> {
    let failures = files.iter().filter(|f| f.failed).count();
    let counts = format!(
        "tests=\"{}\" failures=\"{failures}\" errors=\"0\" skipped=\"0\" time=\"{:.6}\"",
        files.len(),
        total.as_secs_f64()
    );
    let name = xml(&format!("slabvolt {command}"));
    let classname = xml(&format!("slabvolt.{}", command.replace(' ', ".")));
    let mut out = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites name=\"{name}\" {counts}>\n  <testsuite name=\"{name}\" {counts}>\n"
    );
    for f in files {
        let file = xml(&f.file);
        let _ = writeln!(
            out,
            "    <testcase name=\"{file}\" classname=\"{classname}\" file=\"{file}\" time=\"{:.6}\">",
            f.elapsed.as_secs_f64()
        );
        if f.failed {
            let details: Vec<String> = f.errors.iter().map(|e| e.describe(&f.file)).collect();
            let message = details.first().map_or("failed", String::as_str);
            let body = if details.is_empty() {
                message.to_owned()
            } else {
                details.join("\n")
            };
            let _ = writeln!(
                out,
                "      <failure message=\"{}\" type=\"error\">{}</failure>",
                xml(message),
                xml(&body)
            );
        }
        if !f.warnings.is_empty() || !f.info.is_empty() {
            let notes: Vec<String> = f
                .warnings
                .iter()
                .map(|w| format!("warning: {}", w.describe(&f.file)))
                .chain(f.info.iter().map(|i| format!("info: {}", i.describe(&f.file))))
                .collect();
            let _ = writeln!(out, "      <system-err>{}</system-err>", xml(&notes.join("\n")));
        }
        out.push_str("    </testcase>\n");
    }
    out.push_str("  </testsuite>\n</testsuites>\n");
    std::fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_escapes_markup_and_replaces_invalid_characters() {
        assert_eq!(
            xml("<a href=\"x\">'&'</a>\u{0}\u{1f}\u{fffe}\nΩ"),
            "&lt;a href=&quot;x&quot;&gt;&apos;&amp;&apos;&lt;/a&gt;\u{fffd}\u{fffd}\u{fffd}&#10;Ω"
        );
    }

    #[test]
    fn json_escapes_control_characters_and_replaces_nonfinite_numbers() {
        let j = Json::obj(vec![
            ("message", "a\"\\\n\u{1}".into()),
            (
                "rows",
                Json::Array(vec![Json::num(f64::NAN), Json::num(f64::INFINITY), Json::num(1.5)]),
            ),
        ]);
        assert_eq!(
            j.render(),
            "{\n  \"message\": \"a\\\"\\\\\\n\\u0001\",\n  \"rows\": [null,null,1.5]\n}\n"
        );
    }
}
