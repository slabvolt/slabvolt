//! G3: ESP32-C3 Memory Map and Hex/ASCII Viewer panel (#74).
//!
//! Shows internal SRAM (DRAM/IRAM + ICache slice), Mask ROM (only when
//! fetched), IROM/DROM flash windows with live MMU translation, external
//! 4 MiB SpiFlash, RTC fast memory, and modelled peripheral blocks.
//! Supports Follow PC (with disassembly & ELF symbol), Follow SP, symbol
//! jump, sampled write heat, and optional paused-only debugger pokes.

use egui::{Color32, CornerRadius, RichText, Sense, Ui, vec2};
use slabvolt_soc_esp32c3::signal_flow::{MemoryRegionKind, MemorySnapshot};

use crate::theme::{AMBER, BRAND_ORANGE, CHALK, CYAN, DIFF_ADDED, LED_RED, MAGENTA, RULE_DIM};

/// Window request sent to the simulation worker for G3 memory inspection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MemoryViewRequest {
    pub follow_pc: bool,
    pub follow_sp: bool,
    pub raw_flash: bool,
    pub window_base: u32,
    pub window_len: usize,
}

impl Default for MemoryViewRequest {
    fn default() -> Self {
        Self {
            follow_pc: true,
            follow_sp: false,
            raw_flash: false,
            window_base: slabvolt_soc_esp32c3::map::DRAM.0,
            window_len: 256,
        }
    }
}

/// UI state for the G3 Memory Map & Hex Viewer panel.
#[derive(Clone, Debug)]
pub(crate) struct MemoryViewState {
    pub req: MemoryViewRequest,
    pub addr_input: String,
    /// Opt-in paused-only debugger poke toggle (off by default, §10).
    pub poke_enabled: bool,
    pub poke_addr_input: String,
    pub poke_val_input: String,
}

impl Default for MemoryViewState {
    fn default() -> Self {
        Self {
            req: MemoryViewRequest::default(),
            addr_input: "0x3fc7c000".to_owned(),
            poke_enabled: false,
            poke_addr_input: "0x3fc7c000".to_owned(),
            poke_val_input: "0x00".to_owned(),
        }
    }
}

/// Actions returned by [`ui`] to the parent app.
#[derive(Default)]
pub(crate) struct MemoryViewAction {
    pub request_changed: bool,
    pub poke: Option<(u32, u8)>,
}

/// Render the G3 Memory Map and Hex/ASCII view.
pub(crate) fn ui(
    ui: &mut Ui,
    snap: Option<&MemorySnapshot>,
    state: &mut MemoryViewState,
    is_playing: bool,
) -> MemoryViewAction {
    let mut action = MemoryViewAction::default();
    let Some(snap) = snap else {
        ui.weak("No ESP32-C3 memory snapshot available for this circuit.");
        return action;
    };

    // Colour-coded legend.
    ui.horizontal_wrapped(|ui| {
        legend_chip(ui, DIFF_ADDED, "PC");
        legend_chip(ui, CYAN, "SP");
        legend_chip(ui, BRAND_ORANGE, "Write heat");
        legend_chip(ui, MAGENTA, "MMU -> SpiFlash");
        legend_chip(ui, AMBER, "ROM unfetched");
    });
    ui.add_space(4.0);

    // Toolbar: Follow PC, Follow SP, Address jump, Symbol jump.
    ui.horizontal_wrapped(|ui| {
        let mut fpc = state.req.follow_pc;
        if ui.checkbox(&mut fpc, "Follow PC").changed() {
            state.req.follow_pc = fpc;
            if fpc {
                state.req.follow_sp = false;
                state.req.raw_flash = false;
            }
            action.request_changed = true;
        }
        let mut fsp = state.req.follow_sp;
        if ui.checkbox(&mut fsp, "Follow SP").changed() {
            state.req.follow_sp = fsp;
            if fsp {
                state.req.follow_pc = false;
                state.req.raw_flash = false;
            }
            action.request_changed = true;
        }
        ui.separator();
        ui.label(RichText::new("Addr:").monospace().size(11.0));
        let te = ui.add(
            egui::TextEdit::singleline(&mut state.addr_input)
                .desired_width(92.0)
                .font(egui::TextStyle::Monospace),
        );
        if (ui.small_button("Go").clicked() || (te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))))
            && let Some(addr) = parse_hex_u32(&state.addr_input)
        {
            state.req.follow_pc = false;
            state.req.follow_sp = false;
            state.req.raw_flash = false;
            state.req.window_base = addr & !0xf;
            action.request_changed = true;
        }
        if !snap.symbols.is_empty() {
            egui::ComboBox::from_id_salt("mem_sym_jump")
                .selected_text("Jump to symbol...")
                .show_ui(ui, |ui| {
                    for sym in snap.symbols.iter().take(64) {
                        let label = format!("0x{:08x}  {}", sym.addr, sym.name);
                        if ui
                            .selectable_label(false, RichText::new(label).monospace().size(10.5))
                            .clicked()
                        {
                            state.req.follow_pc = false;
                            state.req.follow_sp = false;
                            state.req.raw_flash = false;
                            state.req.window_base = sym.addr & !0xf;
                            state.addr_input = format!("0x{:08x}", sym.addr);
                            action.request_changed = true;
                        }
                    }
                });
        }
    });

    // PC / SP live readout with disassembly & ELF symbol.
    ui.horizontal_wrapped(|ui| {
        let pc_sym = snap
            .pc_symbol
            .as_deref()
            .map_or_else(String::new, |s| format!(" <{s}>"));
        let disasm = snap
            .pc_disasm
            .as_deref()
            .map_or_else(String::new, |d| format!("  |  {d}"));
        ui.label(
            RichText::new(format!("PC: 0x{:08x}{pc_sym}{disasm}", snap.pc))
                .monospace()
                .size(11.0)
                .color(DIFF_ADDED),
        );
        ui.separator();
        let sp_sym = snap
            .sp_symbol
            .as_deref()
            .map_or_else(String::new, |s| format!(" <{s}>"));
        ui.label(
            RichText::new(format!("SP: 0x{:08x}{sp_sym}", snap.sp))
                .monospace()
                .size(11.0)
                .color(CYAN),
        );
    });
    ui.add_space(4.0);

    ui.columns(2, |cols| {
        // Left column: Region map + sampled page heat + MMU table.
        cols[0].label(RichText::new("ESP32-C3 Memory Map").strong().monospace());
        egui::ScrollArea::vertical()
            .id_salt("mem_map_regions")
            .max_height(220.0)
            .show(&mut cols[0], |ui| {
                for reg in &snap.regions {
                    let is_rom_absent = reg.kind == MemoryRegionKind::Rom && !reg.available;
                    let col = if is_rom_absent { AMBER } else { CHALK };
                    let header = format!(
                        "0x{:08x} ({:>4} KiB)  {}",
                        reg.base,
                        reg.size / 1024,
                        reg.name
                    );
                    if ui
                        .selectable_label(false, RichText::new(header).monospace().size(10.5).color(col))
                        .clicked()
                    {
                        state.req.follow_pc = false;
                        state.req.follow_sp = false;
                        state.req.raw_flash = reg.kind == MemoryRegionKind::SpiFlashRaw;
                        state.req.window_base = reg.base;
                        state.addr_input = format!("0x{:08x}", reg.base);
                        action.request_changed = true;
                    }
                    ui.weak(RichText::new(&reg.note).monospace().size(9.5));
                    match reg.kind {
                        MemoryRegionKind::Sram => paint_heat_bar(ui, &snap.sram_page_heat, RULE_DIM),
                        MemoryRegionKind::SpiFlashRaw => paint_heat_bar(ui, &snap.flash_page_heat, RULE_DIM),
                        MemoryRegionKind::RtcFast => paint_heat_bar(ui, &snap.rtc_page_heat, RULE_DIM),
                        _ => {}
                    }
                    ui.add_space(2.0);
                }

                if !snap.mmu_entries.is_empty() {
                    ui.add_space(4.0);
                    ui.label(RichText::new("Cache MMU Entries (click to open SpiFlash)").strong().monospace().size(10.5));
                    for entry in &snap.mmu_entries {
                        let flash_off = entry.flash_offset.unwrap_or(0);
                        let txt = format!(
                            "MMU[{:>3}] 0x{:08x} -> flash 0x{:06x}",
                            entry.index, entry.irom_addr, flash_off
                        );
                        if ui
                            .selectable_label(false, RichText::new(txt).monospace().size(10.0).color(MAGENTA))
                            .clicked()
                        {
                            state.req.follow_pc = false;
                            state.req.follow_sp = false;
                            state.req.raw_flash = true;
                            state.req.window_base = flash_off;
                            state.addr_input = format!("0x{flash_off:06x}");
                            action.request_changed = true;
                        }
                    }
                }
            });

        // Right column: Hex / ASCII dump via peek + Flash jump + optional paused poke.
        cols[1].horizontal_wrapped(|ui| {
            let title = if snap.viewing_raw_flash {
                format!("SpiFlash Dump @ 0x{:06x}", snap.window_base)
            } else {
                format!("Hex/ASCII Dump @ 0x{:08x}", snap.window_base)
            };
            ui.label(RichText::new(title).strong().monospace());
            if let Some(foff) = snap.window_flash_offset
                && !snap.viewing_raw_flash
                && ui.small_button(format!("Open SpiFlash 0x{foff:06x}")).clicked()
            {
                state.req.follow_pc = false;
                state.req.follow_sp = false;
                state.req.raw_flash = true;
                state.req.window_base = foff;
                state.addr_input = format!("0x{foff:06x}");
                action.request_changed = true;
            }
        });

        egui::ScrollArea::vertical()
            .id_salt("mem_hex_dump")
            .max_height(190.0)
            .show(&mut cols[1], |ui| {
                if snap.window_bytes.is_empty() {
                    if !snap.rom_loaded
                        && (slabvolt_soc_esp32c3::map::within(
                            slabvolt_soc_esp32c3::map::IROM_INTERNAL,
                            snap.window_base,
                            1,
                        ) || slabvolt_soc_esp32c3::map::within(
                            slabvolt_soc_esp32c3::map::DROM_INTERNAL,
                            snap.window_base,
                            1,
                        ))
                    {
                        ui.label(
                            RichText::new("ROM not fetched. Run scripts/fetch-esp-rom-elfs.sh (or .ps1) to inspect mask ROM bytes.")
                                .monospace()
                                .size(11.0)
                                .color(AMBER),
                        );
                    } else {
                        ui.weak("No readable bytes at this address.");
                    }
                } else {
                    for (row_idx, chunk) in snap.window_bytes.chunks(16).enumerate() {
                        let row_addr = snap.window_base.wrapping_add((row_idx * 16) as u32);
                        let row_end = row_addr.wrapping_add(chunk.len() as u32);
                        let has_pc = !snap.viewing_raw_flash && snap.pc >= row_addr && snap.pc < row_end;
                        let has_sp = !snap.viewing_raw_flash && snap.sp >= row_addr && snap.sp < row_end;
                        let row_heat = snap
                            .window_byte_heat
                            .get(row_idx * 16..((row_idx * 16) + chunk.len()).min(snap.window_byte_heat.len()))
                            .and_then(|s| s.iter().copied().reduce(f32::max))
                            .unwrap_or(0.0);

                        let mut hex = String::with_capacity(48);
                        let mut ascii = String::with_capacity(16);
                        for &b in chunk {
                            hex.push_str(&format!("{b:02x} "));
                            ascii.push(if b.is_ascii_graphic() || b == b' ' { b as char } else { '.' });
                        }
                        let col = if has_pc {
                            DIFF_ADDED
                        } else if has_sp {
                            CYAN
                        } else if row_heat > 0.15 {
                            BRAND_ORANGE
                        } else {
                            CHALK
                        };
                        ui.label(
                            RichText::new(format!("0x{row_addr:08x}: {hex:<48} |{ascii}|"))
                                .monospace()
                                .size(10.5)
                                .color(col),
                        );
                    }
                }
            });

        // Optional paused-only debugger poke (read-only while running, §10).
        cols[1].add_space(4.0);
        cols[1].horizontal_wrapped(|ui| {
            if is_playing {
                state.poke_enabled = false;
                ui.weak(RichText::new("Memory writes disabled while running (pause to poke).").monospace().size(9.5));
            } else {
                ui.checkbox(&mut state.poke_enabled, "Enable debugger poke (paused)");
                if state.poke_enabled {
                    ui.add(
                        egui::TextEdit::singleline(&mut state.poke_addr_input)
                            .desired_width(86.0)
                            .font(egui::TextStyle::Monospace),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut state.poke_val_input)
                            .desired_width(44.0)
                            .font(egui::TextStyle::Monospace),
                    );
                    if ui.small_button(RichText::new("Poke").color(LED_RED)).clicked()
                        && let (Some(a), Some(v)) = (
                            parse_hex_u32(&state.poke_addr_input),
                            parse_hex_u32(&state.poke_val_input).and_then(|n| u8::try_from(n).ok()),
                        )
                    {
                        action.poke = Some((a, v));
                    }
                }
            }
        });
    });

    action
}

fn paint_heat_bar(ui: &mut Ui, heat: &[f32], border: Color32) {
    if heat.is_empty() {
        return;
    }
    let w = ui.available_width().clamp(80.0, 260.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 6.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::ZERO, Color32::from_rgb(20, 22, 26));
    let cell_w = rect.width() / heat.len() as f32;
    for (i, &h) in heat.iter().enumerate() {
        if h > 0.02 {
            let x0 = rect.min.x + i as f32 * cell_w;
            let c = Color32::from_rgba_unmultiplied(
                BRAND_ORANGE.r(),
                BRAND_ORANGE.g(),
                BRAND_ORANGE.b(),
                (h.clamp(0.0, 1.0) * 255.0).round() as u8,
            );
            let cell = egui::Rect::from_min_size(egui::pos2(x0, rect.min.y), vec2(cell_w.max(1.5), rect.height()));
            painter.rect_filled(cell, CornerRadius::ZERO, c);
        }
    }
    painter.rect_stroke(
        rect,
        CornerRadius::ZERO,
        egui::Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
}

fn legend_chip(ui: &mut Ui, color: Color32, label: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, color);
    ui.label(RichText::new(label).monospace().size(10.0));
}

fn parse_hex_u32(s: &str) -> Option<u32> {
    let trimmed = s.trim();
    if let Some(hex) = trimmed.strip_prefix("0x").or_else(|| trimmed.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        u32::from_str_radix(trimmed, 16).ok()
    }
}
