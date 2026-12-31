#!/usr/bin/env python3
"""Arduino-ESP32 validation sketch harness and compatibility matrix (#220).

Compiles and runs curated upstream espressif/arduino-esp32 tests/validation
sketches as unmodified ESP32-C3 images on Slabvolt, checks UART and electrical
probe assertions, and renders the Markdown compatibility matrix.
"""

from __future__ import annotations

import argparse
import csv
import hashlib
import json
import math
import re
import subprocess
import sys
import tempfile
import time
import tomllib
import xml.etree.ElementTree as ET
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_MATRIX = REPO_ROOT / "tests" / "arduino-validation" / "matrix.toml"
DEFAULT_DOC = REPO_ROOT / "docs" / "src" / "guide" / "arduino-validation.md"
VALID_STATUSES = frozenset({"pass", "fail", "pending", "skip"})
COMPONENT_HEADER_RE = re.compile(r"^\s*\[\[component\]\]\s*$")
TABLE_HEADER_RE = re.compile(r"^\s*\[")
MCU_PART_RE = re.compile(r'^\s*part\s*=\s*"espressif\.esp32-c3"\s*$')


@dataclass
class ProbeAssertion:
    signal: str
    min_v: float | None = None
    max_v: float | None = None
    min_span: float | None = None
    final_min: float | None = None
    final_max: float | None = None


@dataclass
class SketchEntry:
    name: str
    category: str
    enabled: bool
    status: str
    skip_reason: str = ""
    fixture: str = ""
    until: str = "600ms"
    step: str = "100us"
    uart_contains: list[str] = field(default_factory=list)
    uart_not_contains: list[str] = field(default_factory=list)
    probes: list[ProbeAssertion] = field(default_factory=list)
    notes: str = ""


@dataclass
class Matrix:
    upstream_repo: str
    upstream_ref: str
    fqbn: str
    target: str
    sketches: list[SketchEntry]


@dataclass
class CmdResult:
    returncode: int
    stdout: str
    stderr: str


@dataclass
class SketchRunResult:
    name: str
    status: str  # "pass" or "fail"
    duration_s: float
    message: str = ""
    uart_excerpt: str = ""


Executor = Callable[[list[str], Path | None], CmdResult]


def default_executor(cmd: list[str], cwd: Path | None = None) -> CmdResult:
    proc = subprocess.run(
        cmd,
        cwd=str(cwd) if cwd else None,
        capture_output=True,
        text=True,
        check=False,
    )
    return CmdResult(returncode=proc.returncode, stdout=proc.stdout, stderr=proc.stderr)


def load_matrix(path: Path) -> Matrix:
    raw = tomllib.loads(path.read_text(encoding="utf-8"))
    meta = raw.get("meta", {})
    sketches: list[SketchEntry] = []
    for item in raw.get("sketch", []):
        probes = [
            ProbeAssertion(
                signal=str(p["signal"]),
                min_v=float(p["min"]) if "min" in p else None,
                max_v=float(p["max"]) if "max" in p else None,
                min_span=float(p["min_span"]) if "min_span" in p else None,
                final_min=float(p["final_min"]) if "final_min" in p else None,
                final_max=float(p["final_max"]) if "final_max" in p else None,
            )
            for p in item.get("probes", [])
        ]
        sketches.append(
            SketchEntry(
                name=str(item["name"]),
                category=str(item.get("category", "")),
                enabled=bool(item.get("enabled", False)),
                status=str(item.get("status", "skip")),
                skip_reason=str(item.get("skip_reason", "")),
                fixture=str(item.get("fixture", "")),
                until=str(item.get("until", "600ms")),
                step=str(item.get("step", "100us")),
                uart_contains=[str(x) for x in item.get("uart_contains", [])],
                uart_not_contains=[str(x) for x in item.get("uart_not_contains", [])],
                probes=probes,
                notes=str(item.get("notes", "")),
            )
        )
    return Matrix(
        upstream_repo=str(meta.get("upstream_repo", "")),
        upstream_ref=str(meta.get("upstream_ref", "")),
        fqbn=str(meta.get("fqbn", "")),
        target=str(meta.get("target", "")),
        sketches=sketches,
    )


def _toml_str(value: str) -> str:
    return json.dumps(value, ensure_ascii=False)


def _toml_list(items: list[str]) -> str:
    return "[" + ", ".join(_toml_str(x) for x in items) + "]"


def _toml_probe(probe: ProbeAssertion) -> str:
    parts = [f"signal = {_toml_str(probe.signal)}"]
    if probe.min_v is not None:
        parts.append(f"min = {probe.min_v:g}")
    if probe.max_v is not None:
        parts.append(f"max = {probe.max_v:g}")
    if probe.min_span is not None:
        parts.append(f"min_span = {probe.min_span:g}")
    if probe.final_min is not None:
        parts.append(f"final_min = {probe.final_min:g}")
    if probe.final_max is not None:
        parts.append(f"final_max = {probe.final_max:g}")
    return "{ " + ", ".join(parts) + " }"


def serialize_matrix(matrix: Matrix) -> str:
    lines = [
        "# Upstream espressif/arduino-esp32 tests/validation compatibility matrix (#220).",
        "# Updated by scripts/arduino_validation.py; do not edit generated docs by hand.",
        "",
        "[meta]",
        f"upstream_repo = {_toml_str(matrix.upstream_repo)}",
        f"upstream_ref = {_toml_str(matrix.upstream_ref)}",
        f"fqbn = {_toml_str(matrix.fqbn)}",
        f"target = {_toml_str(matrix.target)}",
        "",
    ]
    for s in matrix.sketches:
        lines.append("[[sketch]]")
        lines.append(f"name = {_toml_str(s.name)}")
        lines.append(f"category = {_toml_str(s.category)}")
        lines.append(f"enabled = {'true' if s.enabled else 'false'}")
        lines.append(f"status = {_toml_str(s.status)}")
        if s.enabled:
            lines.append(f"fixture = {_toml_str(s.fixture)}")
            lines.append(f"until = {_toml_str(s.until)}")
            lines.append(f"step = {_toml_str(s.step)}")
            if s.uart_contains:
                lines.append(f"uart_contains = {_toml_list(s.uart_contains)}")
            if s.uart_not_contains:
                lines.append(f"uart_not_contains = {_toml_list(s.uart_not_contains)}")
            if s.probes:
                lines.append("probes = [")
                for p in s.probes:
                    lines.append(f"  {_toml_probe(p)},")
                lines.append("]")
        elif s.skip_reason:
            lines.append(f"skip_reason = {_toml_str(s.skip_reason)}")
        if s.notes:
            lines.append(f"notes = {_toml_str(s.notes)}")
        lines.append("")
    return "\n".join(lines)


def save_matrix(path: Path, matrix: Matrix) -> None:
    path.write_text(serialize_matrix(matrix), encoding="utf-8")


def validate_matrix(matrix: Matrix, base_dir: Path) -> list[str]:
    errors: list[str] = []
    if not matrix.upstream_repo:
        errors.append("meta.upstream_repo is required")
    if not matrix.upstream_ref:
        errors.append("meta.upstream_ref is required")
    if not matrix.fqbn:
        errors.append("meta.fqbn is required")
    if not matrix.target:
        errors.append("meta.target is required")

    seen: set[str] = set()
    for idx, s in enumerate(matrix.sketches):
        label = f"sketch[{idx}] ({s.name or '<unnamed>' })"
        if not s.name:
            errors.append(f"{label}: name is required")
        elif s.name in seen:
            errors.append(f"{label}: duplicate sketch '{s.name}'")
        else:
            seen.add(s.name)

        if not s.category:
            errors.append(f"{label}: category is required")
        if s.status not in VALID_STATUSES:
            errors.append(f"{label}: invalid status '{s.status}'")

        if s.enabled:
            if s.status == "skip":
                errors.append(f"{label}: enabled sketch cannot have status 'skip'")
            if not s.fixture:
                errors.append(f"{label}: enabled sketch requires fixture")
            else:
                fixture_path = base_dir / s.fixture
                if not fixture_path.is_file():
                    errors.append(f"{label}: fixture does not exist: {s.fixture}")
            if not s.uart_contains and not s.uart_not_contains and not s.probes:
                errors.append(f"{label}: enabled sketch must define at least one assertion")
            for p in s.probes:
                if not p.signal:
                    errors.append(f"{label}: probe signal is required")
                if (
                    p.min_v is None
                    and p.max_v is None
                    and p.min_span is None
                    and p.final_min is None
                    and p.final_max is None
                ):
                    errors.append(f"{label}: probe '{p.signal}' has no bounds")
        else:
            if s.status != "skip":
                errors.append(f"{label}: disabled sketch must have status 'skip'")
            if not s.skip_reason.strip():
                errors.append(f"{label}: skipped sketch must explain skip_reason")
    return errors


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def write_runtime_circuit(
    fixture_path: Path,
    out_path: Path,
    app_bin: Path,
    partitions_bin: Path,
) -> None:
    """Copy a fixture circuit and attach ROM-booted firmware to the ESP32-C3 component."""
    lines = fixture_path.read_text(encoding="utf-8").splitlines(keepends=True)
    app_hash = sha256_file(app_bin)
    part_hash = sha256_file(partitions_bin)
    firmware_block = (
        "\n[component.firmware]\n"
        f"app = {_toml_str(str(app_bin.resolve()))}\n"
        f"app_sha256 = {_toml_str(app_hash)}\n"
        'boot = "rom"\n'
        f"partitions = {_toml_str(str(partitions_bin.resolve()))}\n"
        f"partitions_sha256 = {_toml_str(part_hash)}\n"
    )

    in_component = False
    is_esp32c3 = False
    insert_at: int | None = None
    for idx, line in enumerate(lines):
        if COMPONENT_HEADER_RE.match(line):
            if is_esp32c3:
                insert_at = idx
                break
            in_component = True
            is_esp32c3 = False
            continue
        if in_component and TABLE_HEADER_RE.match(line):
            if is_esp32c3:
                insert_at = idx
                break
            in_component = False
        if in_component and MCU_PART_RE.match(line):
            is_esp32c3 = True

    if is_esp32c3 and insert_at is None:
        insert_at = len(lines)
    if insert_at is None:
        raise ValueError(f"no espressif.esp32-c3 component found in {fixture_path}")

    out_lines = list(lines[:insert_at]) + [firmware_block, "\n"] + list(lines[insert_at:])
    out_path.write_text("".join(out_lines), encoding="utf-8")


def extract_uart_text(slabvolt_stdout: str) -> str:
    """Extract concatenated UART0 text from slabvolt run --format json output."""
    data = json.loads(slabvolt_stdout)
    chunks: list[str] = []
    for reading in data.get("readings", []):
        if reading.get("analysis") == "uart" and isinstance(reading.get("text"), str):
            chunks.append(reading["text"])
    return "".join(chunks)


def check_uart_assertions(
    uart_text: str,
    contains: list[str],
    not_contains: list[str],
) -> tuple[bool, list[str]]:
    errors: list[str] = []
    for needle in contains:
        if needle not in uart_text:
            errors.append(f"UART missing expected substring: {needle!r}")
    for needle in not_contains:
        if needle in uart_text:
            errors.append(f"UART contained forbidden substring: {needle!r}")
    return (len(errors) == 0, errors)


def check_probe_assertions(
    csv_path: Path,
    probes: list[ProbeAssertion],
) -> tuple[bool, list[str]]:
    if not probes:
        return True, []
    with csv_path.open("r", encoding="utf-8", newline="") as f:
        reader = csv.DictReader(f)
        if not reader.fieldnames:
            return False, [f"empty CSV waveform file: {csv_path}"]
        series: dict[str, list[float]] = {name: [] for name in reader.fieldnames}
        for row in reader:
            for name in reader.fieldnames:
                raw = row.get(name, "")
                try:
                    val = float(raw)
                except (TypeError, ValueError):
                    continue
                if math.isfinite(val):
                    series[name].append(val)

    errors: list[str] = []
    for p in probes:
        if p.signal not in series:
            errors.append(f"probe column '{p.signal}' not found in {csv_path.name}")
            continue
        vals = series[p.signal]
        if not vals:
            errors.append(f"probe column '{p.signal}' has no finite samples")
            continue
        lo = min(vals)
        hi = max(vals)
        span = hi - lo
        final_v = vals[-1]
        if p.min_v is not None and lo < p.min_v:
            errors.append(f"probe '{p.signal}' min {lo:.4g} < {p.min_v:.4g}")
        if p.max_v is not None and hi > p.max_v:
            errors.append(f"probe '{p.signal}' max {hi:.4g} > {p.max_v:.4g}")
        if p.min_span is not None and span < p.min_span:
            errors.append(f"probe '{p.signal}' span {span:.4g} < {p.min_span:.4g}")
        if p.final_min is not None and final_v < p.final_min:
            errors.append(f"probe '{p.signal}' final {final_v:.4g} < {p.final_min:.4g}")
        if p.final_max is not None and final_v > p.final_max:
            errors.append(f"probe '{p.signal}' final {final_v:.4g} > {p.final_max:.4g}")
    return (len(errors) == 0, errors)


def run_suite(
    *,
    matrix: Matrix,
    matrix_dir: Path,
    upstream_dir: Path,
    build_dir: Path,
    slabvolt_cmd: list[str],
    parts_dir: Path,
    selected: set[str] | None,
    executor: Executor = default_executor,
) -> list[SketchRunResult]:
    results: list[SketchRunResult] = []
    build_dir.mkdir(parents=True, exist_ok=True)
    for s in matrix.sketches:
        if not s.enabled:
            continue
        if selected is not None and s.name not in selected:
            continue
        t0 = time.monotonic()
        sketch_dir = upstream_dir / "tests" / "validation" / s.name
        if not sketch_dir.is_dir():
            results.append(
                SketchRunResult(
                    name=s.name,
                    status="fail",
                    duration_s=time.monotonic() - t0,
                    message=f"upstream sketch directory missing: {sketch_dir}",
                )
            )
            continue

        out_dir = build_dir / s.name
        out_dir.mkdir(parents=True, exist_ok=True)
        compile_res = executor(
            [
                "arduino-cli",
                "compile",
                "--fqbn",
                matrix.fqbn,
                "--output-dir",
                str(out_dir),
                str(sketch_dir),
            ],
            None,
        )
        if compile_res.returncode != 0:
            results.append(
                SketchRunResult(
                    name=s.name,
                    status="fail",
                    duration_s=time.monotonic() - t0,
                    message=f"arduino-cli compile failed: {compile_res.stderr.strip() or compile_res.stdout.strip()}",
                )
            )
            continue

        app_bin = out_dir / f"{s.name}.ino.bin"
        part_bin = out_dir / f"{s.name}.ino.partitions.bin"
        if not app_bin.is_file() or not part_bin.is_file():
            results.append(
                SketchRunResult(
                    name=s.name,
                    status="fail",
                    duration_s=time.monotonic() - t0,
                    message=f"compiled outputs missing in {out_dir}",
                )
            )
            continue

        fixture_path = matrix_dir / s.fixture
        runtime_circuit = out_dir / f"{s.name}.runtime.circuit.toml"
        waves_csv = out_dir / f"{s.name}.waves.csv"
        write_runtime_circuit(fixture_path, runtime_circuit, app_bin, part_bin)

        run_res = executor(
            [
                *slabvolt_cmd,
                "run",
                str(runtime_circuit),
                "--until",
                s.until,
                "--step",
                s.step,
                "--uart",
                "--out",
                str(waves_csv),
                "--format",
                "json",
                "--parts",
                str(parts_dir),
            ],
            None,
        )
        if run_res.returncode != 0:
            results.append(
                SketchRunResult(
                    name=s.name,
                    status="fail",
                    duration_s=time.monotonic() - t0,
                    message=f"slabvolt run failed: {run_res.stderr.strip() or run_res.stdout.strip()}",
                )
            )
            continue

        try:
            uart_text = extract_uart_text(run_res.stdout)
        except (json.JSONDecodeError, TypeError) as exc:
            results.append(
                SketchRunResult(
                    name=s.name,
                    status="fail",
                    duration_s=time.monotonic() - t0,
                    message=f"invalid JSON from slabvolt run: {exc}",
                )
            )
            continue

        uart_ok, uart_errs = check_uart_assertions(uart_text, s.uart_contains, s.uart_not_contains)
        probe_ok, probe_errs = check_probe_assertions(waves_csv, s.probes)
        all_errs = uart_errs + probe_errs
        results.append(
            SketchRunResult(
                name=s.name,
                status="pass" if (uart_ok and probe_ok) else "fail",
                duration_s=time.monotonic() - t0,
                message="; ".join(all_errs),
                uart_excerpt=uart_text[:400],
            )
        )
    return results


def apply_results(matrix: Matrix, results: list[SketchRunResult]) -> None:
    by_name = {r.name: r.status for r in results}
    for s in matrix.sketches:
        if s.name in by_name:
            s.status = by_name[s.name]


def write_junit(path: Path, results: list[SketchRunResult]) -> None:
    failures = sum(1 for r in results if r.status != "pass")
    total_time = sum(r.duration_s for r in results)
    suite = ET.Element(
        "testsuite",
        {
            "name": "arduino-esp32-validation",
            "tests": str(len(results)),
            "failures": str(failures),
            "time": f"{total_time:.3f}",
        },
    )
    for r in results:
        case = ET.SubElement(
            suite,
            "testcase",
            {
                "classname": "arduino_validation",
                "name": r.name,
                "time": f"{r.duration_s:.3f}",
            },
        )
        if r.status != "pass":
            fail = ET.SubElement(case, "failure", {"message": r.message or "assertion failed"})
            fail.text = r.message
    tree = ET.ElementTree(suite)
    ET.indent(tree, space="  ")
    path.parent.mkdir(parents=True, exist_ok=True)
    tree.write(path, encoding="utf-8", xml_declaration=True)


def render_markdown(matrix: Matrix) -> str:
    total = len(matrix.sketches)
    enabled = [s for s in matrix.sketches if s.enabled]
    passed = [s for s in matrix.sketches if s.status == "pass"]
    failed = [s for s in matrix.sketches if s.status == "fail"]
    pending = [s for s in matrix.sketches if s.status == "pending"]
    skipped = [s for s in matrix.sketches if s.status == "skip"]
    bt = "`"
    fence = "```"

    lines = [
        "# Arduino-ESP32 validation suite",
        "",
        f"Slabvolt tracks the upstream {bt}{matrix.upstream_repo}{bt} {bt}tests/validation{bt} suite at release {bt}{matrix.upstream_ref}{bt} on target {bt}{matrix.target}{bt} ({bt}{matrix.fqbn}{bt}).",
        f"Each enabled sketch compiles with {bt}arduino-cli{bt} as an unmodified ESP32-C3 image, boots through the fetched ESP32-C3 mask ROM and bootloader on a minimal {bt}.circuit.toml{bt} fixture, and checks deterministic UART and electrical probe assertions.",
        "",
        "## Summary",
        "",
        "| Metric | Count |",
        "| --- | ---: |",
        f"| Upstream sketches tracked | {total} |",
        f"| Enabled in Slabvolt harness | {len(enabled)} |",
        f"| Passing | {len(passed)} |",
        f"| Pending CI run | {len(pending)} |",
        f"| Failing | {len(failed)} |",
        f"| Skipped | {len(skipped)} |",
        "",
        "## Running locally",
        "",
        f"{fence}bash",
        "# 1. Fetch pinned ESP32-C3 ROM and bootloader (never committed)",
        "scripts/fetch-esp-rom-elfs.sh",
        "",
        "# 2. Validate fixtures, matrix schema, and harness unit tests offline",
        "cargo run -p slabvolt-cli -- circuit check tests/arduino-validation/fixtures",
        "python3 -m unittest discover -s tests/arduino-validation",
        "",
        "# 3. Compile and run enabled upstream sketches (requires arduino-cli + esp32 core)",
        f"git clone --depth 1 --branch {matrix.upstream_ref} https://github.com/{matrix.upstream_repo}.git /tmp/arduino-esp32",
        "python3 scripts/arduino_validation.py run --upstream-dir /tmp/arduino-esp32 --slabvolt target/debug/slabvolt",
        f"{fence}",
        "",
        "## Enabled sketches",
        "",
        "| Sketch | Category | Status | Fixture | Window | Notes |",
        "| --- | --- | --- | --- | --- | --- |",
    ]
    for s in enabled:
        fixture_cell = f"{bt}tests/arduino-validation/{s.fixture}{bt}"
        notes_cell = s.notes.replace("|", "\\|")
        lines.append(
            f"| {bt}{s.name}{bt} | {s.category} | {bt}{s.status}{bt} | {fixture_cell} | {bt}{s.until}{bt} | {notes_cell} |"
        )

    lines.extend(
        [
            "",
            "## Full compatibility matrix",
            "",
            "| Sketch | Category | Status | Reason / Notes |",
            "| --- | --- | --- | --- |",
        ]
    )
    for s in matrix.sketches:
        detail = s.notes if s.enabled else s.skip_reason
        detail_cell = detail.replace("|", "\\|")
        lines.append(f"| {bt}{s.name}{bt} | {s.category} | {bt}{s.status}{bt} | {detail_cell} |")

    lines.append("")
    return "\n".join(lines)


def _cmd_validate(args: argparse.Namespace) -> int:
    matrix_path = Path(args.matrix)
    matrix = load_matrix(matrix_path)
    errors = validate_matrix(matrix, base_dir=matrix_path.parent)
    if errors:
        for e in errors:
            print(f"error: {e}", file=sys.stderr)
        return 1
    enabled = sum(1 for s in matrix.sketches if s.enabled)
    print(f"matrix ok: {len(matrix.sketches)} sketches tracked ({enabled} enabled)")
    return 0


def _cmd_render_doc(args: argparse.Namespace) -> int:
    matrix = load_matrix(Path(args.matrix))
    rendered = render_markdown(matrix)
    out_path = Path(args.output)
    if args.check:
        if not out_path.is_file() or out_path.read_text(encoding="utf-8") != rendered:
            print(
                f"error: {out_path} is out of date; run scripts/arduino_validation.py render-doc",
                file=sys.stderr,
            )
            return 1
        print(f"doc up to date: {out_path}")
        return 0
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(rendered, encoding="utf-8")
    print(f"wrote {out_path}")
    return 0


def _cmd_run(args: argparse.Namespace) -> int:
    matrix_path = Path(args.matrix)
    matrix = load_matrix(matrix_path)
    errors = validate_matrix(matrix, base_dir=matrix_path.parent)
    if errors:
        for e in errors:
            print(f"error: {e}", file=sys.stderr)
        return 2

    selected = set(args.sketches) if args.sketches else None
    build_dir = Path(args.build_dir) if args.build_dir else Path(tempfile.mkdtemp(prefix="sv-arduino-"))
    results = run_suite(
        matrix=matrix,
        matrix_dir=matrix_path.parent,
        upstream_dir=Path(args.upstream_dir),
        build_dir=build_dir,
        slabvolt_cmd=args.slabvolt.split(),
        parts_dir=Path(args.parts_dir),
        selected=selected,
    )

    for r in results:
        tag = "PASS" if r.status == "pass" else "FAIL"
        suffix = f" ({r.message})" if r.message else ""
        print(f"[{tag}] {r.name} ({r.duration_s:.2f}s){suffix}")

    if args.update_matrix:
        apply_results(matrix, results)
        save_matrix(matrix_path, matrix)
    if args.render_doc:
        Path(args.doc_output).write_text(render_markdown(matrix), encoding="utf-8")
    if args.junit:
        write_junit(Path(args.junit), results)
    if args.json:
        payload = [
            {
                "name": r.name,
                "status": r.status,
                "duration_s": round(r.duration_s, 3),
                "message": r.message,
            }
            for r in results
        ]
        Path(args.json).write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")

    return 0 if all(r.status == "pass" for r in results) else 1


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Slabvolt Arduino-ESP32 validation harness")
    parser.add_argument("--matrix", default=str(DEFAULT_MATRIX), help="Path to matrix.toml")
    sub = parser.add_subparsers(dest="command", required=True)

    p_val = sub.add_parser("validate", help="Validate matrix schema and fixture paths")
    p_val.set_defaults(func=_cmd_validate)

    p_doc = sub.add_parser("render-doc", help="Generate Markdown compatibility matrix doc")
    p_doc.add_argument("--output", default=str(DEFAULT_DOC), help="Output Markdown path")
    p_doc.add_argument("--check", action="store_true", help="Fail if doc differs from matrix")
    p_doc.set_defaults(func=_cmd_render_doc)

    p_run = sub.add_parser("run", help="Compile and run enabled upstream validation sketches")
    p_run.add_argument("--upstream-dir", required=True, help="Local checkout of espressif/arduino-esp32")
    p_run.add_argument("--build-dir", default=None, help="Directory for compiled images and CSV waves")
    p_run.add_argument("--slabvolt", default="cargo run -q -p slabvolt-cli --", help="Slabvolt CLI command")
    p_run.add_argument("--parts-dir", default=str(REPO_ROOT / "parts"), help="Parts library directory")
    p_run.add_argument("--sketches", nargs="*", help="Subset of enabled sketch names to run")
    p_run.add_argument("--update-matrix", action="store_true", help="Write pass/fail status back to matrix.toml")
    p_run.add_argument("--render-doc", action="store_true", help="Regenerate Markdown doc after run")
    p_run.add_argument("--doc-output", default=str(DEFAULT_DOC), help="Markdown output path for --render-doc")
    p_run.add_argument("--junit", default=None, help="Write JUnit XML report to this path")
    p_run.add_argument("--json", default=None, help="Write JSON summary report to this path")
    p_run.set_defaults(func=_cmd_run)
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    return int(args.func(args))


if __name__ == "__main__":
    raise SystemExit(main())
