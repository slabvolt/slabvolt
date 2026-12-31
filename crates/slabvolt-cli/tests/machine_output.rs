//! End-to-end tests of machine-readable JSON and JUnit output (#216).

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::ops::Index;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[derive(Debug, PartialEq)]
enum Json {
    Null,
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(BTreeMap<String, Json>),
}

impl Index<&str> for Json {
    type Output = Json;
    fn index(&self, key: &str) -> &Json {
        match self {
            Json::Obj(o) => o.get(key).unwrap_or_else(|| panic!("missing key {key} in {self:?}")),
            _ => panic!("expected object for {key}, got {self:?}"),
        }
    }
}

impl Index<usize> for Json {
    type Output = Json;
    fn index(&self, i: usize) -> &Json {
        &self.arr()[i]
    }
}

impl Json {
    fn arr(&self) -> &[Json] {
        match self {
            Json::Arr(a) => a,
            _ => panic!("expected array, got {self:?}"),
        }
    }
    fn s(&self) -> &str {
        match self {
            Json::Str(s) => s,
            _ => panic!("expected string, got {self:?}"),
        }
    }
    fn n(&self) -> f64 {
        match self {
            Json::Num(n) => *n,
            _ => panic!("expected number, got {self:?}"),
        }
    }
    fn keys(&self) -> Vec<&str> {
        match self {
            Json::Obj(o) => o.keys().map(String::as_str).collect(),
            _ => panic!("expected object, got {self:?}"),
        }
    }
}

struct Parser {
    chars: Vec<char>,
    at: usize,
}

impl Parser {
    fn peek(&mut self) -> Option<char> {
        while self
            .chars
            .get(self.at)
            .is_some_and(|c| matches!(c, ' ' | '\n' | '\r' | '\t'))
        {
            self.at += 1;
        }
        self.chars.get(self.at).copied()
    }
    fn next(&mut self) -> char {
        self.peek().expect("unexpected end of JSON");
        let c = self.chars[self.at];
        self.at += 1;
        c
    }
    fn expect(&mut self, c: char) {
        assert_eq!(self.next(), c, "JSON character {}", self.at);
    }
    fn string(&mut self) -> String {
        self.expect('"');
        let mut out = String::new();
        loop {
            let c = self.chars[self.at];
            self.at += 1;
            match c {
                '"' => return out,
                '\\' => {
                    let e = self.chars[self.at];
                    self.at += 1;
                    match e {
                        '"' | '\\' | '/' => out.push(e),
                        'b' => out.push('\u{8}'),
                        'f' => out.push('\u{c}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let hex: String = self.chars[self.at..self.at + 4].iter().collect();
                            self.at += 4;
                            out.push(char::from_u32(u32::from_str_radix(&hex, 16).unwrap()).unwrap());
                        }
                        _ => panic!("invalid JSON escape {e}"),
                    }
                }
                c if c < ' ' => panic!("unescaped control character in JSON"),
                c => out.push(c),
            }
        }
    }
    fn value(&mut self) -> Json {
        match self.peek().expect("JSON value") {
            '"' => Json::Str(self.string()),
            '[' => {
                self.at += 1;
                let mut a = Vec::new();
                if self.peek() == Some(']') {
                    self.at += 1;
                    return Json::Arr(a);
                }
                loop {
                    a.push(self.value());
                    match self.next() {
                        ',' => {}
                        ']' => return Json::Arr(a),
                        c => panic!("unexpected {c} in array"),
                    }
                }
            }
            '{' => {
                self.at += 1;
                let mut o = BTreeMap::new();
                if self.peek() == Some('}') {
                    self.at += 1;
                    return Json::Obj(o);
                }
                loop {
                    let k = self.string();
                    self.expect(':');
                    let v = self.value();
                    assert!(o.insert(k, v).is_none(), "duplicate JSON key");
                    match self.next() {
                        ',' => {}
                        '}' => return Json::Obj(o),
                        c => panic!("unexpected {c} in object"),
                    }
                }
            }
            _ => {
                let start = self.at;
                while self
                    .chars
                    .get(self.at)
                    .is_some_and(|c| !matches!(c, ',' | ']' | '}' | ' ' | '\n' | '\r' | '\t'))
                {
                    self.at += 1;
                }
                let token: String = self.chars[start..self.at].iter().collect();
                match token.as_str() {
                    "null" => Json::Null,
                    _ => Json::Num(token.parse().unwrap_or_else(|_| panic!("invalid JSON token {token:?}"))),
                }
            }
        }
    }
}

fn parse_json(s: &str) -> Json {
    let mut p = Parser {
        chars: s.chars().collect(),
        at: 0,
    };
    let v = p.value();
    assert_eq!(p.peek(), None, "trailing data after JSON: {s}");
    v
}

/// A small XML tree built by a strict parser sufficient for JUnit reports.
#[derive(Debug, Default)]
struct Xml {
    name: String,
    attrs: BTreeMap<String, String>,
    text: String,
    children: Vec<Xml>,
}

impl Xml {
    fn child(&self, name: &str) -> Option<&Xml> {
        self.children.iter().find(|c| c.name == name)
    }
    fn all<'a>(&'a self, name: &str, out: &mut Vec<&'a Xml>) {
        for c in &self.children {
            if c.name == name {
                out.push(c);
            }
            c.all(name, out);
        }
    }
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        let end = rest.find(';').expect("unterminated XML entity");
        let e = &rest[..end];
        out.push(match e {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let n = e.strip_prefix("#x").map_or_else(
                    || e.strip_prefix('#').expect("unknown XML entity").parse::<u32>().unwrap(),
                    |h| u32::from_str_radix(h, 16).unwrap(),
                );
                char::from_u32(n).unwrap()
            }
        });
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

fn parse_xml(path: &Path) -> Xml {
    let s = std::fs::read_to_string(path).unwrap();
    for c in s.chars() {
        assert!(
            matches!(c, '\t' | '\n' | '\r') || (c >= ' ' && c != '\u{fffe}' && c != '\u{ffff}'),
            "invalid XML character {c:?}"
        );
    }
    let mut rest = s
        .strip_prefix("<?xml version=\"1.0\" encoding=\"UTF-8\"?>")
        .expect("XML declaration");
    let mut stack: Vec<Xml> = Vec::new();
    let mut root = None;
    while !rest.is_empty() {
        if let Some(tag) = rest.strip_prefix('<') {
            let end = tag.find('>').expect("unterminated XML tag");
            let body = &tag[..end];
            rest = &tag[end + 1..];
            if let Some(name) = body.strip_prefix('/') {
                let done = stack.pop().expect("closing tag");
                assert_eq!(done.name, name);
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(done);
                } else {
                    assert!(root.replace(done).is_none(), "multiple XML roots");
                }
                continue;
            }
            let empty = body.ends_with('/');
            let body = body.trim_end_matches('/');
            let name_end = body.find(char::is_whitespace).unwrap_or(body.len());
            let mut el = Xml {
                name: body[..name_end].to_owned(),
                ..Xml::default()
            };
            let mut attrs = body[name_end..].trim_start();
            while !attrs.is_empty() {
                let (k, v) = attrs.split_once("=\"").expect("quoted XML attribute");
                let (v, after) = v.split_once('"').expect("closed XML attribute");
                assert!(!v.contains('<'), "unescaped < in attribute");
                assert!(el.attrs.insert(k.to_owned(), unescape(v)).is_none());
                attrs = after.trim_start();
            }
            if empty {
                stack.last_mut().expect("parent element").children.push(el);
            } else {
                stack.push(el);
            }
        } else {
            let end = rest.find('<').unwrap_or(rest.len());
            let t = &rest[..end];
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&unescape(t));
            } else {
                assert!(t.trim().is_empty(), "text outside XML root");
            }
            rest = &rest[end..];
        }
    }
    assert!(stack.is_empty(), "unclosed XML elements: {s}");
    let root = root.expect("XML root");
    assert_eq!(root.name, "testsuites");
    assert_eq!(root.children.len(), 1);
    assert_eq!(root.children[0].name, "testsuite");
    root
}

const LED: &str = "circuits/examples/led-resistor.circuit.toml";
const BAD: &str = "format = 1\n[circuit]\nname = \"x\"\ncolour = \"red\"\n";
const WARN: &str = r#"format = 1
[circuit]
name = "warn"
ground = "gnd"
[[component]]
ref = "V1"
part = "bench.psu"
params = { volts = 5.0 }
[[component]]
ref = "D1"
part = "generic.led-red-0603"
[[net]]
name = "vcc"
kind = "power"
pins = ["V1.+", "D1.A"]
[[net]]
name = "gnd"
kind = "ground"
pins = ["V1.-", "D1.K"]
"#;
const ERC_ERROR: &str = r#"format = 1
[circuit]
name = "GPIO overvoltage"
ground = "gnd"
[[component]]
ref = "V3"
part = "bench.psu"
params = { volts = 3.3 }
[[component]]
ref = "V5"
part = "bench.psu"
params = { volts = 5.0 }
[[component]]
ref = "U1"
part = "espressif.esp32-c3"
[[net]]
name = "v3v3"
kind = "power"
pins = ["V3.+", "U1.3V3"]
[[net]]
name = "v5"
kind = "power"
pins = ["V5.+", "U1.GPIO4"]
[[net]]
name = "gnd"
kind = "ground"
pins = ["V3.-", "V5.-", "U1.GND"]
"#;
const SPICE: &str =
    "divider\nV1 in 0 DC 1 AC 1\nR1 in out 1k\nR2 out 0 1k\n.op\n.dc V1 0 1 1\n.ac lin 2 10 20\n.tran 10u 20u\n.end\n";

struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("slabvolt-machine-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn file(&self, name: &str, content: &str) -> PathBuf {
        let p = self.0.join(name);
        std::fs::write(&p, content).unwrap();
        p
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn cli<I, S>(args: I) -> Output
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    Command::new(env!("CARGO_BIN_EXE_slabvolt"))
        .current_dir(repo())
        .args(args)
        .output()
        .unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8(o.stdout.clone()).unwrap()
}

fn err(o: &Output) -> String {
    String::from_utf8(o.stderr.clone()).unwrap()
}

fn assert_code(o: &Output, code: i32) {
    assert_eq!(o.status.code(), Some(code), "stdout:\n{}\nstderr:\n{}", out(o), err(o));
}

fn json(o: &Output, code: i32) -> Json {
    assert_code(o, code);
    parse_json(&out(o))
}

fn st(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn assert_junit(root: &Xml, tests: usize, failures: usize) {
    for e in [root, &root.children[0]] {
        assert_eq!(e.attrs["tests"], tests.to_string());
        assert_eq!(e.attrs["failures"], failures.to_string());
        assert_eq!(e.attrs["errors"], "0");
    }
    let mut cases = Vec::new();
    root.all("testcase", &mut cases);
    assert_eq!(cases.len(), tests);
    assert_eq!(cases.iter().filter(|c| c.child("failure").is_some()).count(), failures);
}

#[test]
fn check_json_lists_every_file_with_positioned_errors() {
    let t = Temp::new("check");
    let circuits = t.0.join("circuits");
    std::fs::create_dir(&circuits).unwrap();
    let bad = circuits.join("a-bad.circuit.toml");
    std::fs::write(&bad, BAD).unwrap();
    let good = circuits.join("b-good.circuit.toml");
    std::fs::copy(repo().join(LED), &good).unwrap();

    let j = json(
        &cli([
            Path::new("circuit"),
            Path::new("check"),
            Path::new("--format"),
            Path::new("json"),
            &circuits,
        ]),
        1,
    );
    assert_eq!(j.keys(), ["files", "schema_version", "status"]);
    assert_eq!(j["schema_version"].n(), 1.0);
    assert_eq!(j["status"].s(), "error");
    assert_eq!(j["files"].arr().len(), 2);
    let f = &j["files"][0];
    assert_eq!(f.keys(), ["errors", "file", "info", "status", "warnings"]);
    assert_eq!(f["file"].s(), st(&bad));
    assert_eq!(f["status"].s(), "error");
    let e = &f["errors"][0];
    assert_eq!(
        e.keys(),
        [
            "citation",
            "code",
            "column",
            "components",
            "line",
            "message",
            "nets",
            "rule"
        ]
    );
    assert_eq!(e["line"].n(), 4.0);
    assert_eq!(e["column"].n(), 1.0);
    assert_eq!(e["code"].s(), "circuit.schema");
    assert_eq!(e["rule"].s(), "circuit.schema");
    let text = cli([Path::new("circuit"), Path::new("check"), &bad]);
    assert!(err(&text).contains(&format!("{}:4:1: {}", bad.display(), e["message"].s())));

    let g = &j["files"][1];
    assert_eq!(g["file"].s(), st(&good));
    assert_eq!(g["status"].s(), "ok");
    assert!(g["errors"].arr().is_empty());

    let ok = json(&cli(["circuit", "check", "--format", "json", LED]), 0);
    assert_eq!(ok["status"].s(), "ok");
    assert_eq!(ok["files"][0]["file"].s(), LED);
}

#[test]
fn check_json_includes_erc_findings_and_matches_text() {
    let t = Temp::new("erc");
    let warn = t.file("warn.circuit.toml", WARN);
    let bad = t.file("erc.circuit.toml", ERC_ERROR);
    let rail = WARN
        .replace(
            "ref = \"D1\"\npart = \"generic.led-red-0603\"",
            "ref = \"U1\"\npart = \"espressif.esp32-c3\"\n[[component]]\nref = \"U2\"\npart = \"ti.ne555\"",
        )
        .replace("\"V1.+\", \"D1.A\"", "\"V1.+\", \"U1.3V3\", \"U2.VCC\"")
        .replace("\"V1.-\", \"D1.K\"", "\"V1.-\", \"U1.GND\", \"U2.GND\"");
    let rail = t.file("rail.circuit.toml", &rail);

    let j = json(
        &cli(["circuit", "check", "--format", "json", st(&warn), st(&bad), st(&rail)]),
        1,
    );
    assert_eq!(j["files"].arr().len(), 3);
    let w = &j["files"][0];
    assert_eq!(w["status"].s(), "ok");
    let finding = w["warnings"]
        .arr()
        .iter()
        .find(|f| f["code"].s() == "erc.led_no_resistor")
        .expect("LED warning");
    assert_eq!(finding["components"][0].s(), "D1");
    assert_eq!(finding["line"].n(), 10.0);
    assert_eq!(finding["column"].n(), 7.0);

    let e = j["files"][1]["errors"]
        .arr()
        .iter()
        .find(|f| f["code"].s() == "erc.gpio_overvoltage")
        .expect("GPIO error");
    assert!(!e["citation"].s().is_empty());
    assert!(e["line"].n() > 0.0);

    assert!(
        j["files"][2]["warnings"]
            .arr()
            .iter()
            .any(|f| f["code"].s() == "circuit.rail" && f["message"].s().contains("no common supply range")),
        "{:?}",
        j["files"][2]
    );

    for (i, file) in [&warn, &bad, &rail].iter().enumerate() {
        let text = err(&cli(["circuit", "check", st(file)]));
        let lines: Vec<&str> = text
            .lines()
            .filter(|l| l.starts_with("warning: ") || l.starts_with("error: ") || l.starts_with("info: "))
            .filter(|l| !l.ends_with("circuit file(s) failed"))
            .collect();
        let f = &j["files"][i];
        let count = f["errors"].arr().len() + f["warnings"].arr().len() + f["info"].arr().len();
        assert_eq!(lines.len(), count, "{text}\n{f:?}");
        for key in ["errors", "warnings", "info"] {
            for d in f[key].arr() {
                assert!(lines.iter().any(|l| l.contains(d["message"].s())), "{d:?}\n{text}");
            }
        }
    }
}

#[test]
fn check_json_reports_setup_failures_and_empty_directories() {
    let t = Temp::new("setup");
    let report = t.0.join("report.xml");
    let empty = json(
        &cli(["circuit", "check", "--format", "json", "--junit", st(&report), st(&t.0)]),
        0,
    );
    assert_eq!(empty["status"].s(), "ok");
    assert!(empty["files"].arr().is_empty());
    assert_junit(&parse_xml(&report), 0, 0);

    let missing = t.0.join("missing.circuit.toml");
    let j = json(
        &cli([
            "circuit",
            "check",
            "--format",
            "json",
            "--junit",
            st(&report),
            st(&missing),
        ]),
        1,
    );
    assert_eq!(j["status"].s(), "error");
    assert_eq!(j["files"][0]["file"].s(), st(&missing));
    assert_eq!(j["files"][0]["errors"][0]["line"], Json::Null);
    assert_junit(&parse_xml(&report), 1, 1);
}

#[test]
fn run_json_reports_circuit_readings_logs_and_warnings() {
    let t = Temp::new("run");
    let text = cli(["run", LED, "--until", "20us"]);
    assert_code(&text, 0);
    let j = json(&cli(["run", LED, "--until", "20us", "--format", "json"]), 0);
    assert_eq!(
        j.keys(),
        [
            "errors",
            "exit_reason",
            "file",
            "readings",
            "schema_version",
            "status",
            "warnings"
        ]
    );
    assert_eq!(j["file"].s(), LED);
    assert_eq!(j["status"].s(), "ok");
    assert_eq!(j["exit_reason"].s(), "completed");
    assert!(j["errors"].arr().is_empty());
    assert!(j["warnings"].arr().is_empty());
    let r = &j["readings"][0];
    assert_eq!(r["analysis"].s(), "transient");
    let columns: Vec<&str> = r["columns"].arr().iter().map(Json::s).collect();
    assert_eq!(columns, ["time", "v(vcc)", "v(led_a)", "i(R1)"]);
    let csv = out(&text);
    let rows: Vec<&str> = csv.lines().skip(1).collect();
    assert_eq!(r["rows"].arr().len(), rows.len());
    for (row, line) in r["rows"].arr().iter().zip(rows) {
        for (v, expected) in row.arr().iter().zip(line.split(',')) {
            let expected: f64 = expected.parse().unwrap();
            assert!((v.n() - expected).abs() < 1e-9);
        }
    }

    let src = std::fs::read_to_string(repo().join(LED))
        .unwrap()
        .replace("signal = \"i(R1)\"", "signal = \"v(nowhere)\"");
    let missing = t.file("missing.circuit.toml", &src);
    let csv = t.0.join("out.csv");
    let log = t.0.join("log.csv");
    let j = json(
        &cli([
            "run",
            st(&missing),
            "--until",
            "20us",
            "--format",
            "json",
            "--out",
            st(&csv),
            "--log",
            st(&log),
        ]),
        0,
    );
    assert_eq!(j["readings"][0]["rows"][0][3], Json::Null);
    assert_eq!(j["readings"][1]["analysis"].s(), "log");
    assert_eq!(j["readings"][1]["columns"][1].s(), "LED current");
    assert_eq!(j["warnings"].arr().len(), 2);
    assert!(csv.is_file() && log.is_file());
}

#[test]
fn run_json_reports_every_spice_analysis() {
    let t = Temp::new("spice");
    let f = t.file("divider.cir", SPICE);
    let j = json(&cli(["run", st(&f), "--format", "json"]), 0);
    let kinds: Vec<&str> = j["readings"].arr().iter().map(|r| r["analysis"].s()).collect();
    assert_eq!(kinds, ["op", "dc", "ac", "transient"]);
    let op = &j["readings"][0];
    let i = op["columns"].arr().iter().position(|c| c.s() == "v(out)").unwrap();
    assert!((op["rows"][0][i].n() - 0.5).abs() < 1e-6);
    assert_eq!(j["readings"][1]["columns"][0].s(), "v1");
    assert_eq!(j["readings"][2]["columns"][0].s(), "frequency");
}

#[test]
fn run_json_includes_ohms_and_uart() {
    let t = Temp::new("ohms");
    let f = t.file(
        "ohm.circuit.toml",
        r#"format = 1
[circuit]
name = "ohm-cli"
ground = "gnd"
[[component]]
ref = "R1"
part = "generic.resistor"
params = { resistance = 330.0 }
[[net]]
name = "gnd"
kind = "ground"
pins = ["R1.2"]
[[net]]
name = "a"
pins = ["R1.1"]
[[instrument]]
ref = "XMM1"
kind = "multimeter"
mode = "ohms"
probes = ["v(a,gnd)"]
"#,
    );
    let j = json(&cli(["run", st(&f), "--ohms", "--format", "json"]), 0);
    assert_eq!(j["readings"].arr().len(), 1);
    let r = &j["readings"][0];
    assert_eq!(r["analysis"].s(), "ohms");
    assert_eq!(r["instrument"].s(), "XMM1");
    assert!((r["ohms"].n() - 330.0).abs() < 1.0);

    let j = json(
        &cli([
            "run",
            "circuits/demos/blink.circuit.toml",
            "--until",
            "3ms",
            "--step",
            "100us",
            "--uart",
            "--format",
            "json",
        ]),
        0,
    );
    assert!(
        j["readings"]
            .arr()
            .iter()
            .any(|r| r["analysis"].s() == "uart" && r["text"].s().contains("ohmforge blink 1 Hz")),
        "UART text missing"
    );
}

#[test]
fn run_json_and_junit_report_failures() {
    let t = Temp::new("run-fail");
    let report = t.0.join("run.xml");
    let bad = t.file("bad.circuit.toml", BAD);
    let j = json(&cli(["run", st(&bad), "--format", "json", "--junit", st(&report)]), 1);
    assert_eq!(j["status"].s(), "error");
    assert_eq!(j["exit_reason"].s(), "error");
    assert_eq!(j["errors"][0]["line"].n(), 4.0);
    assert_eq!(j["errors"][0]["column"].n(), 1.0);
    assert!(j["readings"].arr().is_empty());
    assert_junit(&parse_xml(&report), 1, 1);

    let missing = t.0.join("missing.cir");
    let j = json(
        &cli(["run", st(&missing), "--format", "json", "--junit", st(&report)]),
        1,
    );
    assert_eq!(j["file"].s(), st(&missing));
    assert_eq!(j["status"].s(), "error");
    assert_eq!(j["errors"][0]["line"], Json::Null);
    assert_junit(&parse_xml(&report), 1, 1);

    let ok = cli(["run", LED, "--until", "20us", "--junit", st(&report)]);
    assert_code(&ok, 0);
    assert!(out(&ok).starts_with("time,"));
    assert_junit(&parse_xml(&report), 1, 0);
}

#[test]
fn junit_check_writes_one_escaped_case_per_file() {
    let t = Temp::new("junit");
    let good = t.file("a&b.circuit.toml", WARN);
    let bad = t.file("bad.circuit.toml", ERC_ERROR);
    let syntax = t.file(
        "syntax.circuit.toml",
        "format = 1\n[circuit]\nname = \"x\"\n\"<&'\\\"\" = 1\n",
    );
    let report = t.0.join("check.xml");
    let o = cli([
        "circuit",
        "check",
        "--junit",
        st(&report),
        st(&good),
        st(&bad),
        st(&syntax),
    ]);
    assert_code(&o, 1);
    assert_eq!(out(&o), format!("ok  {}\n", good.display()));
    let x = parse_xml(&report);
    assert_junit(&x, 3, 2);
    let cases = &x.children[0].children;
    assert_eq!(cases[0].attrs["name"], st(&good));
    assert!(
        cases[0]
            .child("system-err")
            .unwrap()
            .text
            .contains("erc.led_no_resistor")
    );
    let failure = cases[1].child("failure").unwrap();
    assert!(failure.text.contains("erc.gpio_overvoltage"));
    assert!(failure.attrs["message"].contains("erc.gpio_overvoltage"));
    let third = cases[2].child("failure").unwrap();
    assert!(third.text.contains("&"), "{}", third.text);
    let raw = std::fs::read_to_string(&report).unwrap();
    assert!(raw.contains("a&amp;b.circuit.toml"));
}

#[test]
fn junit_cannot_overwrite_inputs_and_write_failures_exit_1() {
    let t = Temp::new("junit-paths");
    let f = t.file("input.cir", "divider\nV1 in 0 1\nR1 in 0 1k\n.op\n.end\n");
    let before = std::fs::read_to_string(&f).unwrap();
    assert_code(&cli(["run", st(&f), "--junit", st(&f)]), 2);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), before);

    let circuit = t.file("input.circuit.toml", WARN);
    assert_code(&cli(["circuit", "check", st(&circuit), "--junit", st(&circuit)]), 2);
    assert_eq!(std::fs::read_to_string(&circuit).unwrap(), WARN);

    let nowhere = t.0.join("no-dir").join("report.xml");
    let j = json(&cli(["run", st(&f), "--format", "json", "--junit", st(&nowhere)]), 1);
    assert_eq!(j["status"].s(), "error");
    assert_code(&cli(["circuit", "check", st(&circuit), "--junit", st(&nowhere)]), 1);
}

#[test]
fn bom_json_matches_csv_lines_and_totals() {
    let t = Temp::new("bom");
    let csv = out(&cli(["bom", LED]));
    let j = json(&cli(["bom", LED, "--format", "json"]), 0);
    assert_eq!(j.keys(), ["lines", "schema_version", "totals"]);
    assert_eq!(j["schema_version"].n(), 1.0);
    let lines = j["lines"].arr();
    let rows: Vec<Vec<String>> = csv
        .lines()
        .skip(1)
        .map(|l| l.split(',').map(|v| v.trim_matches('"').to_owned()).collect())
        .collect();
    assert_eq!(lines.len(), rows.len() - 1);
    for (l, row) in lines.iter().zip(&rows) {
        let refs: Vec<&str> = l["references"].arr().iter().map(Json::s).collect();
        assert_eq!(refs.join(", "), row[0]);
        assert_eq!(l["manufacturer"].s(), row[1]);
        assert_eq!(l["mpn"].s(), row[2]);
        assert_eq!(l["quantity"].n(), row[3].parse::<f64>().unwrap());
        assert_eq!(l["supplier"].s(), row[4]);
        assert_eq!(l["sku"].s(), row[5]);
        assert_eq!(l["url"].s(), row[6]);
        assert!((l["unit_price_zar"].n() - row[7].parse::<f64>().unwrap()).abs() < 1e-9);
        assert!((l["extended_price_zar"].n() - row[8].parse::<f64>().unwrap()).abs() < 1e-9);
    }
    assert_eq!(j["totals"]["quantity"].n(), 2.0);
    assert_eq!(j["totals"]["price_zar_cents"].n(), 57.0);
    assert_eq!(j["totals"]["price_zar"].n(), 0.57);

    let file = t.0.join("bom.json");
    let written = cli(["bom", LED, "--format", "json", "--out", st(&file)]);
    assert_code(&written, 0);
    assert!(written.stdout.is_empty());
    assert_eq!(parse_json(&std::fs::read_to_string(file).unwrap()), j);

    let grouped = out(&cli(["bom", "dimmer"]));
    let dimmer = json(&cli(["bom", "dimmer", "--format", "json"]), 0);
    let total: f64 = grouped
        .lines()
        .last()
        .unwrap()
        .rsplit(',')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!((dimmer["totals"]["price_zar"].n() - total).abs() < 1e-9);
    assert_eq!(dimmer["lines"].arr().len(), grouped.lines().count() - 2);
}

#[test]
fn default_text_and_csv_output_are_unchanged() {
    let t = Temp::new("defaults");
    let good = t.file("good.circuit.toml", WARN);
    let check = cli(["circuit", "check", st(&good)]);
    assert_code(&check, 0);
    assert_eq!(out(&check), format!("ok  {}\n", good.display()));
    assert_eq!(
        err(&check),
        format!(
            "warning: {}: [erc.led_no_resistor] D1 has no series current-limiting resistor to V1\nchecked 1 circuit file(s)\n",
            good.display()
        )
    );
    let explicit = cli(["circuit", "check", "--format", "text", st(&good)]);
    assert_eq!(explicit.stdout, check.stdout);
    assert_eq!(explicit.stderr, check.stderr);

    let legacy = cli(["circuit", "check", "--json", st(&good)]);
    assert_code(&legacy, 0);
    assert_eq!(parse_json(&out(&legacy))[0].keys(), ["file", "findings"]);
    let report = t.0.join("legacy.xml");
    let legacy_junit = cli(["circuit", "check", "--json", "--junit", st(&report), st(&good)]);
    assert_eq!(legacy_junit.stdout, legacy.stdout);
    assert_junit(&parse_xml(&report), 1, 0);

    let spice = t.file(
        "op.cir",
        "divider\nV1 in 0 DC 1\nR1 in out 1k\nR2 out 0 1k\n.op\n.end\n",
    );
    let run = cli(["run", st(&spice)]);
    assert_code(&run, 0);
    assert!(out(&run).starts_with("Operating point ("));
    assert!(out(&run).contains("  v(out)"));
    let explicit = cli(["run", st(&spice), "--format", "text"]);
    assert_eq!(explicit.stdout, run.stdout);
    assert_eq!(explicit.stderr, run.stderr);

    let cir = cli(["run", LED, "--until", "20us"]);
    assert_code(&cir, 0);
    assert!(out(&cir).starts_with("time,v(vcc),v(led_a),i(R1)\n"));
    assert_eq!(
        cli(["run", LED, "--until", "20us", "--format", "text"]).stdout,
        cir.stdout
    );

    let bom = cli(["bom", st(&good)]);
    assert_code(&bom, 0);
    assert_eq!(
        out(&bom),
        concat!(
            "References,Manufacturer,MPN,Quantity,Supplier,SKU,URL,UnitPriceZAR,ExtPriceZAR\n",
            "\"D1\",\"Kingbright\",\"APT1608EC\",1,\"lcsc\",\"C72038\",\"https://www.lcsc.com/product-detail/C72038.html\",0.45,0.45\n",
            "\"TOTAL\",\"\",\"\",,\"\",\"\",\"\",,0.45\n"
        )
    );
    assert_eq!(cli(["bom", st(&good), "--format", "csv"]).stdout, bom.stdout);
}

#[test]
fn usage_errors_exit_with_2() {
    let cases: &[&[&str]] = &[
        &["circuit", "check"],
        &["circuit", "check", "--format"],
        &["circuit", "check", "--format", "xml", LED],
        &["circuit", "check", "--format", "json", "--json", LED],
        &["circuit", "check", LED, "--junit"],
        &["circuit", "fmt", "--format", "json", LED],
        &["run"],
        &["run", LED, "--format", "csv"],
        &["run", LED, "--format"],
        &["run", LED, "--step", "bad"],
        &["run", LED, "--junit"],
        &["run", "x.cir", "--format", "xml"],
        &["run", "x.cir", "--junit"],
        &["bom"],
        &["bom", LED, "--format", "text"],
        &["bom", LED, "--format"],
        &["bom", LED, "--format", "xlsx"],
    ];
    for c in cases {
        let o = cli(*c);
        assert_eq!(
            o.status.code(),
            Some(2),
            "{c:?}\nstdout: {}\nstderr: {}",
            out(&o),
            err(&o)
        );
    }
}

#[test]
fn failed_bom_exits_with_1() {
    let t = Temp::new("bom-fail");
    let bad = t.file("bad.circuit.toml", BAD);
    let o = cli(["bom", st(&bad), "--format", "json"]);
    assert_code(&o, 1);
    assert!(o.stdout.is_empty());
}
