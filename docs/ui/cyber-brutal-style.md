# Cyber-brutalist style guide

Slabvolt's desktop app has two looks: **Classic** (the default) and the optional **Cyber-brutalist** theme, with two layouts: **Classic** (the single scrolling page) and **Dashboard** (a fixed mission-control grid). The theme and layout are picked in the header and saved in `config.toml`:

```toml
[appearance]
theme = "cyber-brutalist"   # or "classic"
layout = "dashboard"        # or "classic"
```

An unknown name falls back to Classic and keeps every other setting. Tests always start in Classic.

The same `config.toml` also holds `[console]` and `[scope]`. `[scope] event_headroom` (default 3, range 1 to 16) sizes the waveform-viewer sample ring when a PWM records extra edge samples; raise it if the status strip says a scope trace is dropping history.

The theme is presentation only. Every number, unit, warning and waveform is the same in both looks; a theme never rounds, smooths, clamps or invents a reading.

## Style rules

1. **Near-black, hard rules.** Background `INK` (4, 4, 6), panels `INK_PANEL` (10, 10, 12), 1 px grey rules (`RULE`, 78, 78, 84), radius at most 2 px, no shadows, no gradients, no glow.
2. **Corner brackets.** Framed panels get 2 px chalk L-brackets, 10 px long, on all four corners.
3. **Colour is data.** Chrome (frames, buttons, labels, rules, text) is grey or white on black. Colour appears only on data:
   - cyan `#19f0ff` (`data`): the primary trace or reading;
   - magenta `#ff2bd6` (`data_alt`): the second trace or reading, meters, the logo mark;
   - acid green `#b4ff1e` (`ok`), acid yellow `#ffe61e` (`warn`), signal red `#ff3b3b` (`fail`): status only.
   Where an instrument colour-codes channels (scope CH1 to CH4, PSU outputs), a channel's colour follows it through its card outline, trace and readout.
4. **Mono type.** JetBrains Mono (no-ligature build) for everything. Panel titles and pills are CAPS; readings and units never are (`mA`, not `MA`).
5. **Dense, still layout.** Every Dashboard panel has a fixed slot. Warnings, the console, changing values and hover never move or resize anything. No scrolling marquee; the status strip and status bar are static, one line, truncated.
6. **No easing.** `animation_time` is 0; hover is an instant invert (chalk fill, black text).
7. **Errors are visible, never obstructive.** They go to the status strip in the `warn`/`fail` colour, name the schematic component (`R1`, `U1`), reach the log console, and never open a modal or block input.
8. **Scanlines are a hint.** A static 1 px line every 3 px at white alpha 5, only over plots. Never animated, never over text panels.
9. **No marketing chrome.** No user name or avatar (generic or omitted), no fake latency, server time or uptime. The window title stays "Slabvolt".
10. **Wire current is COD-13.** The theme has a `current` colour slot and `wire` stroke for it; it does not animate wires yet.

## Tokens

All tokens live in one `Copy` struct, `slabvolt_ui::theme::Theme`. Painters read `theme::current(ctx)`; never hard-code a colour in a painter.

| Token | Classic | Cyber-brutalist | Use |
|---|---|---|---|
| `panel_fill` | egui dark panel | `INK_PANEL` | panel background |
| `rule` | none | 1 px `RULE` | panel outline |
| `radius` | 8 | 2 | panel and widget corners |
| `bracket`, `bracket_len` | none | 2 px `CHALK`, 10 | corner brackets |
| `title_tab` | none | none (slot for a filled title tab) | panel title tab |
| `caps_titles` | false | true | CAPS panel titles and pills |
| `wire` | none (muted) | `CHALK_DIM` | schematic wires |
| `grid` | none | `RULE_DIM` | plot grids |
| `scanlines` | false | true | plot overlay and sweep line |
| `data` | teal | cyan | primary data |
| `data_alt` | teal | magenta | secondary data |
| `current` | teal | cyan | COD-13 moving-current hook |
| `ok` / `warn` / `fail` | teal / amber / LED red | acid green / acid yellow / signal red | status |

Classic's values equal the constants the app used before the theme existed, and a test checks Classic's frame is unchanged.

`theme::apply(ctx, kind)` sets the visuals, fonts, animation time and stores the tokens; the app calls it once at start and again only when the theme changes.

## Widget kit (`slabvolt_ui::kit`)

| Widget | Signature | Notes |
|---|---|---|
| Bracketed frame | `framed(ui, add) -> InnerResponse<R>` | theme frame plus brackets |
| Panel with header | `Panel::new(title).dot(colour).action("VIEW ALL ->").show(ui, add) -> PanelResponse<R>` | status dot, CAPS title, right-aligned action; `action_clicked` |
| Plain panel | `panel(ui, title, add)` | `Panel` without dot or action |
| Segmented dial | `seg_dial(ui, &mut f64, &SegDial) -> Response` | drag or scroll; fraction 0..1; marks changed |
| Segmented gauge | `seg_gauge(ui, f64, &SegDial) -> Response` | read-only; `lit_segments` lights one segment for any value above 0 |
| Big readout | `big_readout(ui, value, unit, colour)` | 26 pt value, small unit |
| Status pill | `status_pill(ui, Status, text)` | `Status::{Idle, Ok, Warn, Fail}`; idle is neutral |
| ON/OFF pill | `on_off_pill(ui, on) -> Response` | fixed 44 × 20, clickable |
| Channel card | `channel_card(ui, colour, add)` | coloured outline for a channel or output |
| Key/value column | `kv_column(ui, id_salt, &[(&str, String)])` | right-side parameters |
| Mono table | `mono_table(ui, id_salt, headers, rows)` | dense table with rules |
| Accordion | `accordion_row(ui, text, heading)`, `fold_marker(open)` | `[+]`/`[-]`, instant invert on hover |
| Status bar | `status_bar(ui, &[String])` | one truncated line joined by bullets |
| Scanlines | `scanlines(painter, rect, &Theme)` | no-op unless the theme asks |
| Brackets | `brackets(painter, rect, stroke, len)` | for custom painters |

`SegDial { segments: 24, sweep_deg: 270.0, size: 120.0, text, caption, colour }` by default. Widgets keep their size as values change (tested).

### Not yet in the kit

Left nav rail, sparkline, a reusable waveform/logic plot (the scope painter is still demo code), hex view, code view with gutter, block diagram, heat map (2D colour scale plus an optional 3D surface inset), a non-modal toast, per-instrument channel colour sets (CH1 to CH4), tabs, a progress/sweep bar, pinout/package diagram, property inspector, schematic-diff pane, coverage/donut and stacked breakdown, in-plot protocol-decode badges, cursor triad (T / M1 / M2) with timing readouts, recommendation/action cards, PCB layer toggle, DRC issue list, watch expressions, and a pass/fail status matrix.

## Component → view map

Future views should be built from the kit; the gaps above are what each still needs.

| View | Kit widgets | Missing |
|---|---|---|
| Logic analyzer with protocol decode | Panel, mono_table (decoded frames), status_pill, kv_column, status_bar | logic plot, channel colour sets, nav rail, in-plot decode badges, cursor triad |
| Breadboard with current glow and docked instruments | Panel, channel_card, big_readout, seg_gauge, `current` token | breadboard painter, heat/glow (COD-13) |
| Multi-instrument panel (4-ch scope, spectrum, logic, PSU) | Panel, channel_card, on_off_pill, big_readout, seg_dial, kv_column | waveform plot (incl. dual-Y), spectrum plot, channel colours |
| WiFi/MQTT/HTTP packet inspector | Panel, mono_table, status_pill, accordion_row | hex view, tabs, RSSI / channel spectrum, topic and HTTP tables |
| GDB debugger | Panel, mono_table (registers, call stack, breakpoints), accordion_row (peripherals) | code view, hex view, watch expressions, docked scope/logic triggered by a breakpoint |
| Scenario sweeps / design review | Panel, mono_table, status_pill, seg_gauge | heat map (shmoo), progress bar, variant cards with sparklines, recommendation/action cards, LOG/LIN/DEC sweep config |
| Deep BOM (stock, ZAR, lead time, lifecycle) | Panel, mono_table, status_pill, big_readout (totals) | sortable columns, price-history sparkline, distributor stock, lifecycle (NRND / EOL) pills |
| KiCad/PCB export preview | Panel, kv_column, status_pill | board preview painter, layer toggle, DRC issue list, split schematic/PCB |
| Stress/failure overlays | status_pill, `warn`/`fail` tokens, scanlines | heat map on the part, overlay painter, toast, margin-% list |
| ESP32 internals block diagram | Panel, kv_column, status_pill | block diagram, bus-utilization bars, data-inspect hex, quick-view tiles |
| Advanced UART console | Panel, status_bar, mono_table | code/log view with timestamps, hex view, decode panel, GPIO/peripheral annotation cards |
| Editor split with live sim | Panel, status_bar | code view, split pane, property inspector, in-schematic error markers, live-values strip |
| Headless CI results | Panel, mono_table, status_pill, big_readout | sparkline, pass/fail status matrix, coverage bars, waveform-diff (golden vs sim) |
| Project dashboard | Panel (dot, action), big_readout, status_pill, mono_table, status_bar | nav rail, sparkline, donut / coverage |
| Thermal / power analysis (PCB heat map) | Panel, mono_table (hottest components), status_pill, status_bar | heat map, colour-scale legend, 3D surface inset, stacked power breakdown |
| Simulation control & diagnostics | Panel, big_readout, status_pill, kv_column, status_bar | sparkline (Msps / real-time), progress bar, sim-speed slider |
| Schematic merge / collaboration review | Panel, status_pill | schematic-diff pane, version history list, conflict bar |
| Component inspector (pinout, datasheet, live values) | Panel, kv_column, big_readout, status_pill, mono_table | pinout/package diagram, live-values strip |

## Mockups

Two external reference sets exist and must not be committed to the repo:

- First pass (14 views), kept outside the repository.
- Updated set (33 JPGs, 2026-12-01) with a contact sheet, plus a lettered picker of only the logo/wordmark concepts (A to G), kept outside the repository.

The views share these patterns, all now in the kit except the items listed under "Not yet in the kit": panel headers with a status dot, CAPS title and a right-aligned `VIEW ALL ->`; big coloured readouts; coloured-outline channel and PSU cards with ON/OFF pills; right-side key/value columns; a thin status-bar footer; a left nav rail. The t310 set adds thermal colour-scale maps, in-plot protocol-decode badges, cursor triads, variant/test cards with sparklines, recommendation cards, a property inspector, pinout/package diagrams, coverage/donuts, a schematic-diff pane, PCB layer toggles and DRC lists, watch expressions, and a pass/fail status matrix.

Mockup details that break the rules above (scrolling tickers, user names or avatars, fake latency, wall-clock or server time, coloured chrome, marketing slogans, rain/reflection as in-app chrome) are left out. Currency in the product stays ZAR when a price is shown; mixed `$` in a mockup is not a cue to switch.

## Brand


The brand is the Slabvolt kit in [`assets/brand/`](../../assets/brand/README.md) (it replaced the earlier Ohmforge logo D). The kit README is the reference for files, colours and usage rules.

| Piece | File | Where it is used |
|---|---|---|
| Icon tile | `slabvolt-icon.svg`, `slabvolt-icon-small.svg` (16 to 64 px), `slabvolt.ico`, `png/slabvolt-icon-{16,32,48,64,192,256,512}.png` | Window and taskbar icon, both themes (`slabvolt_ui::brand::APP_ICON_PNG`, 256 px); Windows exe icon (`slabvolt.ico`, embedded by `slabvolt-app`'s build script) |
| Marks | `slabvolt-mark.svg`, `slabvolt-mark-compact.svg`, `slabvolt-mark-mini.svg` | Docs, avatars and large surfaces |
| Stacked lockup | `slabvolt-stacked.svg`, `png/slabvolt-stacked-560.png` | README, social |
| Header lockup | `slabvolt-header.svg`, `png/slabvolt-header-{1,2,3}x.png` | **Cyber-brutalist dashboard header only**; Classic keeps its text label |

Rules:

- **Colours.** Signal orange `#ff5a14`, white `#f4f4f6` and rule grey `#4e4e54` on near-black `#060608`. The word is SLAB white and VOLT orange. Never recolour or redraw the wordmark, and never recolour it by theme. Cyan, magenta and acid are data colours for plots and UI only, never in the logo.
- **In-app use.** The header lockup is 24 pt tall; the app loads the 1x, 2x or 3x PNG for the display scale (next whole step up, never enlarged) and falls back to the "SLABVOLT" text label if the art does not decode. It replaces the label only under the Cyber-brutalist theme.
- **Regenerate** with the kit's `tools/build_kit.py` (deterministic; see the kit README). `assets/social-preview.png`, `assets/favicon*`, `assets/icon-*.png`, `assets/apple-touch-icon.png` and `docs/theme/favicon.*` are copies of kit files.