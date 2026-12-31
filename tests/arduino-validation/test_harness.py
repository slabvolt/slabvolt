"""Unit and schema tests for the Arduino-ESP32 validation harness (#220)."""

from __future__ import annotations

import hashlib
import json
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPTS_DIR = REPO_ROOT / "scripts"
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import arduino_validation as av  # noqa: E402


class MatrixSchemaTests(unittest.TestCase):
    def test_repo_matrix_loads_and_validates(self) -> None:
        matrix_path = REPO_ROOT / "tests" / "arduino-validation" / "matrix.toml"
        matrix = av.load_matrix(matrix_path)
        errors = av.validate_matrix(matrix, base_dir=matrix_path.parent)
        self.assertEqual(errors, [], f"matrix validation errors: {errors}")

        self.assertGreaterEqual(len(matrix.sketches), 35)
        enabled = [s for s in matrix.sketches if s.enabled]
        self.assertGreaterEqual(len(enabled), 6)
        enabled_names = {s.name for s in enabled}
        for required in ("gpio", "timer", "adc_pwm", "i2c_master", "spi", "uart"):
            self.assertIn(required, enabled_names)

    def test_validate_matrix_rejects_bad_entries(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            matrix = av.Matrix(
                upstream_repo="espressif/arduino-esp32",
                upstream_ref="3.3.12",
                fqbn="esp32:esp32:esp32c3",
                target="esp32c3",
                sketches=[
                    av.SketchEntry(
                        name="dup",
                        category="gpio",
                        enabled=True,
                        status="pass",
                        fixture="fixtures/missing.circuit.toml",
                        until="100ms",
                        step="100us",
                        uart_contains=[],
                        uart_not_contains=[],
                        probes=[],
                    ),
                    av.SketchEntry(
                        name="dup",
                        category="wireless",
                        enabled=False,
                        status="skip",
                        skip_reason="",
                    ),
                    av.SketchEntry(
                        name="bad_status",
                        category="wireless",
                        enabled=False,
                        status="unknown",
                        skip_reason="not modelled",
                    ),
                ],
            )
            errors = av.validate_matrix(matrix, base_dir=base)
            joined = "\n".join(errors)
            self.assertIn("duplicate sketch", joined)
            self.assertIn("fixture does not exist", joined)
            self.assertIn("must define at least one assertion", joined)
            self.assertIn("skip_reason", joined)
            self.assertIn("invalid status", joined)


class FirmwareInjectionTests(unittest.TestCase):
    def test_inject_firmware_adds_rom_block_without_mutating_source(self) -> None:
        fixture_text = (
            'format = 1\n\n'
            '[circuit]\nname = "Test"\nground = "gnd"\n\n'
            '[[component]]\nref = "V1"\npart = "bench.psu"\n\n'
            '[[component]]\nref = "U1"\npart = "espressif.esp32-c3"\n'
            'params = { quiescent_a = 0.023 }\n\n'
            '[[net]]\nname = "gnd"\nkind = "ground"\npins = ["V1.-", "U1.GND"]\n'
        )
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fixture = root / "test.circuit.toml"
            fixture.write_text(fixture_text, encoding="utf-8")
            app_bin = root / "sketch.ino.bin"
            part_bin = root / "sketch.ino.partitions.bin"
            app_bin.write_bytes(b"APP_IMAGE_BYTES")
            part_bin.write_bytes(b"PART_TABLE_BYTES")

            out_path = root / "runtime.circuit.toml"
            av.write_runtime_circuit(fixture, out_path, app_bin, part_bin)

            self.assertEqual(fixture.read_text(encoding="utf-8"), fixture_text)
            rendered = out_path.read_text(encoding="utf-8")
            self.assertIn("[component.firmware]", rendered)
            self.assertIn('boot = "rom"', rendered)
            self.assertIn(hashlib.sha256(b"APP_IMAGE_BYTES").hexdigest(), rendered)
            self.assertIn(hashlib.sha256(b"PART_TABLE_BYTES").hexdigest(), rendered)
            # Firmware block must sit immediately under U1, before [[net]].
            self.assertLess(rendered.index("[component.firmware]"), rendered.index("[[net]]"))
            self.assertGreater(rendered.index("[component.firmware]"), rendered.index('part = "espressif.esp32-c3"'))


class AssertionEvaluationTests(unittest.TestCase):
    def test_extract_uart_from_slabvolt_json(self) -> None:
        payload = json.dumps(
            {
                "ok": True,
                "readings": [
                    {"analysis": "uart", "instrument": "U1", "signal": "UART0", "text": "Hello Arduino!\n0 Failures\n"}
                ],
            }
        )
        self.assertEqual(av.extract_uart_text(payload), "Hello Arduino!\n0 Failures\n")

    def test_uart_assertions_pass_and_fail(self) -> None:
        ok, errs = av.check_uart_assertions(
            "ESP-ROM:esp32c3\n1 Tests 0 Failures 0 Ignored\nOK\n",
            contains=["ESP-ROM:esp32c3", "0 Failures"],
            not_contains=["Guru Meditation", "FAIL"],
        )
        self.assertTrue(ok)
        self.assertEqual(errs, [])

        ok2, errs2 = av.check_uart_assertions(
            "ESP-ROM:esp32c3\nGuru Meditation Error\n",
            contains=["0 Failures"],
            not_contains=["Guru Meditation"],
        )
        self.assertFalse(ok2)
        self.assertEqual(len(errs2), 2)

    def test_probe_assertions_on_csv_waveforms(self) -> None:
        csv_text = (
            "time,v(vdd),v(led_gpio),v(adc_in)\n"
            "0.0,3.30,0.02,1.65\n"
            "0.001,3.30,3.28,1.65\n"
            "0.002,3.30,0.03,1.65\n"
        )
        with tempfile.TemporaryDirectory() as tmp:
            csv_path = Path(tmp) / "waves.csv"
            csv_path.write_text(csv_text, encoding="utf-8")

            probes = [
                av.ProbeAssertion(signal="v(vdd)", min_v=3.1, max_v=3.5),
                av.ProbeAssertion(signal="v(led_gpio)", min_span=2.0),
                av.ProbeAssertion(signal="v(adc_in)", final_min=1.5, final_max=1.8),
            ]
            ok, errs = av.check_probe_assertions(csv_path, probes)
            self.assertTrue(ok, f"unexpected probe errors: {errs}")

            bad_probes = [
                av.ProbeAssertion(signal="v(vdd)", min_v=4.5),
                av.ProbeAssertion(signal="v(adc_in)", min_span=1.0),
                av.ProbeAssertion(signal="v(missing)", min_v=0.0),
            ]
            ok2, errs2 = av.check_probe_assertions(csv_path, bad_probes)
            self.assertFalse(ok2)
            self.assertEqual(len(errs2), 3)


class RunnerAndMatrixUpdateTests(unittest.TestCase):
    def test_runner_executes_and_updates_matrix_and_junit(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "fixtures").mkdir()
            fixture = root / "fixtures" / "demo.circuit.toml"
            fixture.write_text(
                'format = 1\n[circuit]\nname = "Demo"\nground = "gnd"\n'
                '[[component]]\nref = "U1"\npart = "espressif.esp32-c3"\n'
                '[[net]]\nname = "vdd"\nkind = "power"\npins = ["U1.3V3"]\n',
                encoding="utf-8",
            )
            upstream = root / "arduino-esp32"
            sketch_dir = upstream / "tests" / "validation" / "demo"
            sketch_dir.mkdir(parents=True)
            (sketch_dir / "demo.ino").write_text("void setup(){} void loop(){}\n", encoding="utf-8")

            matrix = av.Matrix(
                upstream_repo="espressif/arduino-esp32",
                upstream_ref="3.3.12",
                fqbn="esp32:esp32:esp32c3",
                target="esp32c3",
                sketches=[
                    av.SketchEntry(
                        name="demo",
                        category="system",
                        enabled=True,
                        status="pending",
                        fixture="fixtures/demo.circuit.toml",
                        until="10ms",
                        step="100us",
                        uart_contains=["0 Failures"],
                        uart_not_contains=["Guru Meditation"],
                        probes=[av.ProbeAssertion(signal="v(vdd)", min_v=3.0, max_v=3.6)],
                    ),
                    av.SketchEntry(
                        name="wifi",
                        category="wireless",
                        enabled=False,
                        status="skip",
                        skip_reason="Wi-Fi radio not modelled",
                    ),
                ],
            )

            def fake_exec(cmd: list[str], cwd: Path | None = None) -> av.CmdResult:
                if cmd[0] == "arduino-cli":
                    out_dir = Path(cmd[cmd.index("--output-dir") + 1])
                    out_dir.mkdir(parents=True, exist_ok=True)
                    (out_dir / "demo.ino.bin").write_bytes(b"BIN")
                    (out_dir / "demo.ino.partitions.bin").write_bytes(b"PART")
                    return av.CmdResult(returncode=0, stdout="compiled ok", stderr="")
                if "run" in cmd:
                    csv_path = Path(cmd[cmd.index("--out") + 1])
                    csv_path.write_text("time,v(vdd)\n0.0,3.3\n0.01,3.3\n", encoding="utf-8")
                    out_json = json.dumps(
                        {"ok": True, "readings": [{"analysis": "uart", "text": "1 Tests 0 Failures\n"}]}
                    )
                    return av.CmdResult(returncode=0, stdout=out_json, stderr="")
                return av.CmdResult(returncode=1, stdout="", stderr="unexpected command")

            results = av.run_suite(
                matrix=matrix,
                matrix_dir=root,
                upstream_dir=upstream,
                build_dir=root / "build",
                slabvolt_cmd=["slabvolt"],
                parts_dir=REPO_ROOT / "parts",
                selected=None,
                executor=fake_exec,
            )
            self.assertEqual(len(results), 1)
            self.assertEqual(results[0].status, "pass", results[0].message)

            av.apply_results(matrix, results)
            self.assertEqual(matrix.sketches[0].status, "pass")
            self.assertEqual(matrix.sketches[1].status, "skip")

            junit_path = root / "report.xml"
            av.write_junit(junit_path, results)
            xml_text = junit_path.read_text(encoding="utf-8")
            self.assertIn('tests="1"', xml_text)
            self.assertIn('failures="0"', xml_text)
            self.assertIn('name="demo"', xml_text)

    def test_rendered_markdown_matches_committed_doc(self) -> None:
        matrix_path = REPO_ROOT / "tests" / "arduino-validation" / "matrix.toml"
        doc_path = REPO_ROOT / "docs" / "src" / "guide" / "arduino-validation.md"
        matrix = av.load_matrix(matrix_path)
        rendered = av.render_markdown(matrix)
        self.assertTrue(doc_path.exists(), f"missing doc: {doc_path}")
        self.assertEqual(doc_path.read_text(encoding="utf-8"), rendered)


    def test_save_matrix_roundtrip_and_failure_paths(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = REPO_ROOT / "tests" / "arduino-validation" / "matrix.toml"
            loaded = av.load_matrix(src)
            out_toml = root / "roundtrip.toml"
            av.save_matrix(out_toml, loaded)
            reloaded = av.load_matrix(out_toml)
            self.assertEqual(len(reloaded.sketches), len(loaded.sketches))
            self.assertEqual(
                [(s.name, s.enabled, s.status) for s in reloaded.sketches],
                [(s.name, s.enabled, s.status) for s in loaded.sketches],
            )

            # Verify compile failure is reported cleanly without crashing
            (root / "fixtures").mkdir()
            (root / "fixtures" / "bad.circuit.toml").write_text(
                'format = 1\n[circuit]\nname = "Bad"\nground = "gnd"\n'
                '[[component]]\nref = "U1"\npart = "espressif.esp32-c3"\n',
                encoding="utf-8",
            )
            upstream = root / "up"
            (upstream / "tests" / "validation" / "bad").mkdir(parents=True)
            mini = av.Matrix(
                upstream_repo="espressif/arduino-esp32",
                upstream_ref="3.3.12",
                fqbn="esp32:esp32:esp32c3",
                target="esp32c3",
                sketches=[
                    av.SketchEntry(
                        name="bad",
                        category="system",
                        enabled=True,
                        status="pending",
                        fixture="fixtures/bad.circuit.toml",
                        uart_contains=["OK"],
                    )
                ],
            )
            res = av.run_suite(
                matrix=mini,
                matrix_dir=root,
                upstream_dir=upstream,
                build_dir=root / "build",
                slabvolt_cmd=["slabvolt"],
                parts_dir=REPO_ROOT / "parts",
                selected=None,
                executor=lambda cmd, cwd=None: av.CmdResult(1, "", "syntax error"),
            )
            self.assertEqual(len(res), 1)
            self.assertEqual(res[0].status, "fail")
            self.assertIn("arduino-cli compile failed", res[0].message)

if __name__ == "__main__":
    unittest.main()
