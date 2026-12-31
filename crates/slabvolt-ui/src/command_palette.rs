//! Unified Ctrl+K / Cmd+K command and part search palette (#207).
//!
//! One keyboard-driven search over the components and nets of the open
//! circuit, the instruments, the demo circuits and recent files, and the
//! editor and app commands. Results are ranked by match quality (exact,
//! prefix, word, substring, fuzzy) and grouped by kind, with the group that
//! holds the best match first.

use std::path::PathBuf;

use egui::{Align2, Color32, Context, Key, Modifiers, RichText, Sense, Ui, vec2};

use crate::kind::DemoKind;

/// What a palette row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PaletteKind {
    Component,
    Net,
    Instrument,
    Circuit,
    Command,
}

impl PaletteKind {
    /// The CAPS group header.
    pub(crate) fn header(self) -> &'static str {
        match self {
            Self::Component => "COMPONENTS",
            Self::Net => "NETS",
            Self::Instrument => "INSTRUMENTS",
            Self::Circuit => "DEMOS & RECENT FILES",
            Self::Command => "COMMANDS",
        }
    }
}

/// How well a query matches, weakest first so the derived order compares quality.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum MatchRank {
    Fuzzy,
    Substring,
    Word,
    Prefix,
    Exact,
}

/// An instrument the palette can bring into view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Instrument {
    Scope,
    LogicAnalyser,
    Meters,
    SerialConsole,
    LogConsole,
}

/// An editor or app command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AppCommand {
    New,
    Open,
    Save,
    SaveAs,
    Undo,
    Redo,
    PartsPalette,
    Wire,
    Label,
    RotateClockwise,
    RotateCounterClockwise,
    Duplicate,
    Delete,
    PlayPause,
    Reset,
    ToggleTheme,
    ToggleLayout,
    ViewSchematic,
    ViewBreadboard,
    ViewSplit,
    LogConsole,
    OperatingEnvelope,
    About,
}

/// What choosing a row does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PaletteAction {
    SelectComponent(String),
    SelectNet(String),
    Instrument(Instrument),
    Demo(DemoKind),
    Example(&'static str),
    Recent(PathBuf),
    Command(AppCommand),
}

/// One searchable row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PaletteEntry {
    pub(crate) kind: PaletteKind,
    pub(crate) title: String,
    pub(crate) detail: String,
    pub(crate) shortcut: Option<&'static str>,
    /// Text the query is matched against (title first).
    pub(crate) fields: Vec<String>,
    pub(crate) action: PaletteAction,
}

/// A matched row with its rank.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PaletteHit {
    pub(crate) entry: PaletteEntry,
    pub(crate) rank: MatchRank,
}

/// Matched rows of one kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PaletteGroup {
    pub(crate) kind: PaletteKind,
    pub(crate) items: Vec<PaletteHit>,
}

/// Rank of `query` against one `text`, or `None` when it does not match.
pub(crate) fn match_rank(query: &str, text: &str) -> Option<MatchRank> {
    let q = query.trim().to_lowercase();
    let t = text.to_lowercase();
    if q.is_empty() {
        return Some(MatchRank::Fuzzy);
    }
    if t == q {
        return Some(MatchRank::Exact);
    }
    if t.starts_with(&q) {
        return Some(MatchRank::Prefix);
    }
    if let Some(at) = t.find(&q) {
        let before = t[..at].chars().next_back();
        return Some(match before {
            Some(c) if c.is_alphanumeric() => MatchRank::Substring,
            _ => MatchRank::Word,
        });
    }
    let mut chars = t.chars();
    if q.chars().all(|qc| chars.any(|tc| tc == qc)) {
        return Some(MatchRank::Fuzzy);
    }
    None
}

/// Best rank of `query` over the entry's fields.
fn entry_rank(entry: &PaletteEntry, query: &str) -> Option<MatchRank> {
    entry.fields.iter().filter_map(|f| match_rank(query, f)).max()
}

/// Filter, rank and group `entries` for `query`.
pub(crate) fn search(entries: &[PaletteEntry], query: &str) -> Vec<PaletteGroup> {
    let mut groups: Vec<PaletteGroup> = Vec::new();
    for entry in entries {
        let Some(rank) = entry_rank(entry, query) else {
            continue;
        };
        let hit = PaletteHit {
            entry: entry.clone(),
            rank,
        };
        match groups.iter_mut().find(|g| g.kind == entry.kind) {
            Some(g) => g.items.push(hit),
            None => groups.push(PaletteGroup {
                kind: entry.kind,
                items: vec![hit],
            }),
        }
    }
    for g in &mut groups {
        g.items
            .sort_by(|a, b| b.rank.cmp(&a.rank).then_with(|| a.entry.title.cmp(&b.entry.title)));
    }
    let best = |g: &PaletteGroup| g.items.iter().map(|i| i.rank).max();
    groups.sort_by(|a, b| best(b).cmp(&best(a)).then_with(|| a.kind.cmp(&b.kind)));
    groups
}

/// Rows in display order.
pub(crate) fn flatten(groups: &[PaletteGroup]) -> Vec<&PaletteHit> {
    groups.iter().flat_map(|g| g.items.iter()).collect()
}

/// Whether Ctrl+K / Cmd+K opens the palette: only when the key was pressed
/// and no text field has keyboard focus.
pub(crate) fn shortcut_opens(pressed: bool, text_field_focused: bool) -> bool {
    pressed && !text_field_focused
}

/// Open/closed state, the query and the highlighted row.
#[derive(Debug, Clone, Default)]
pub(crate) struct PaletteState {
    pub(crate) open: bool,
    pub(crate) query: String,
    pub(crate) selected: usize,
    /// Focus the search field on the next frame.
    focus_search: bool,
}

/// Keys the open palette consumed this frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PaletteKeys {
    pub(crate) up: bool,
    pub(crate) down: bool,
    pub(crate) enter: bool,
    pub(crate) close: bool,
}

impl PaletteState {
    pub(crate) fn open(&mut self) {
        self.open = true;
        self.query.clear();
        self.selected = 0;
        self.focus_search = true;
    }

    pub(crate) fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.selected = 0;
    }

    /// Move the highlight by `delta` rows, staying within `len` rows.
    pub(crate) fn move_selection(&mut self, delta: i32, len: usize) {
        if len == 0 {
            self.selected = 0;
            return;
        }
        let next = (self.selected as i64 + i64::from(delta)).clamp(0, len as i64 - 1);
        self.selected = next as usize;
    }
}

/// Handle Ctrl+K / Cmd+K and, while open, the navigation keys. Called before
/// the editor shortcuts so the palette's Esc and Enter are not also seen by
/// them.
pub(crate) fn handle_keys(ctx: &Context, state: &mut PaletteState) -> PaletteKeys {
    let typing = ctx.text_edit_focused();
    let toggle = ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::K));
    if toggle {
        if state.open {
            state.close();
        } else if shortcut_opens(true, typing) {
            state.open();
        }
    }
    let mut keys = PaletteKeys::default();
    if !state.open {
        return keys;
    }
    ctx.input_mut(|i| {
        keys.up = i.consume_key(Modifiers::NONE, Key::ArrowUp);
        keys.down = i.consume_key(Modifiers::NONE, Key::ArrowDown);
        keys.enter = i.consume_key(Modifiers::NONE, Key::Enter);
        keys.close = i.consume_key(Modifiers::NONE, Key::Escape);
    });
    if keys.close {
        state.close();
    }
    keys
}

/// Draw the palette. Returns the action of the row chosen with Enter or a click.
pub(crate) fn show(
    ctx: &Context,
    state: &mut PaletteState,
    keys: PaletteKeys,
    entries: &[PaletteEntry],
) -> Option<PaletteAction> {
    if !state.open {
        return None;
    }
    let groups = search(entries, &state.query);
    let rows = flatten(&groups);
    if keys.down {
        state.move_selection(1, rows.len());
    }
    if keys.up {
        state.move_selection(-1, rows.len());
    }
    if state.selected >= rows.len() {
        state.selected = rows.len().saturating_sub(1);
    }
    let mut chosen: Option<PaletteAction> = None;
    if keys.enter
        && let Some(hit) = rows.get(state.selected)
    {
        chosen = Some(hit.entry.action.clone());
    }

    let pal = crate::theme::current(ctx);
    let screen = ctx.content_rect();
    let width = (screen.width() - 24.0).clamp(240.0, 560.0);
    egui::Area::new(egui::Id::unique("command_palette_207"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_TOP, vec2(0.0, 64.0))
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(pal.panel_fill)
                .stroke(pal.rule)
                .corner_radius(0.0)
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(width);
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut state.query)
                            .hint_text("Search parts, nets, instruments, demos, commands")
                            .desired_width(f32::INFINITY),
                    );
                    edit.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::TextInput,
                            true,
                            "Command and part search. Up and Down move, Enter chooses, Escape closes",
                        )
                    });
                    if std::mem::take(&mut state.focus_search) {
                        edit.request_focus();
                    }
                    if edit.changed() {
                        state.selected = 0;
                    }
                    ui.add_space(6.0);
                    let count = rows.len();
                    let summary = if count == 0 {
                        "NO MATCHES".to_owned()
                    } else {
                        format!("{count} RESULTS")
                    };
                    ui.label(RichText::new(summary).monospace().size(11.0).weak());
                    egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
                        let mut index = 0;
                        for group in &groups {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(group.kind.header())
                                    .monospace()
                                    .size(11.0)
                                    .strong()
                                    .weak(),
                            );
                            for hit in &group.items {
                                let selected = index == state.selected;
                                if row(ui, hit, selected, keys.up || keys.down) {
                                    chosen = Some(hit.entry.action.clone());
                                }
                                index += 1;
                            }
                        }
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("UP/DOWN MOVE   ENTER CHOOSE   ESC CLOSE")
                            .monospace()
                            .size(10.0)
                            .weak(),
                    );
                });
        });
    if chosen.is_some() {
        state.close();
    }
    chosen
}

/// One result row: instant-invert when highlighted. Returns true on click.
fn row(ui: &mut Ui, hit: &PaletteHit, selected: bool, moved: bool) -> bool {
    let height = 22.0;
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    let visuals = ui.visuals();
    let text = visuals.text_color();
    let muted = visuals.weak_text_color();
    let invert = selected || response.hovered();
    let (fg, dim) = if invert {
        (Color32::BLACK, Color32::BLACK)
    } else {
        (text, muted)
    };
    if invert {
        ui.painter().rect_filled(rect, 0.0, Color32::WHITE);
    }
    let font = egui::FontId::monospace(13.0);
    ui.painter().text(
        rect.left_center() + vec2(8.0, 0.0),
        Align2::LEFT_CENTER,
        &hit.entry.title,
        font.clone(),
        fg,
    );
    let title_w = ui.painter().layout_no_wrap(hit.entry.title.clone(), font, fg).size().x;
    if !hit.entry.detail.is_empty() {
        ui.painter().text(
            rect.left_center() + vec2(16.0 + title_w, 0.0),
            Align2::LEFT_CENTER,
            &hit.entry.detail,
            egui::FontId::monospace(11.0),
            dim,
        );
    }
    if let Some(shortcut) = hit.entry.shortcut {
        ui.painter().text(
            rect.right_center() - vec2(8.0, 0.0),
            Align2::RIGHT_CENTER,
            shortcut,
            egui::FontId::monospace(11.0),
            dim,
        );
    }
    let label = match hit.entry.shortcut {
        Some(s) => format!("{} {} {s}", hit.entry.kind.header(), hit.entry.title),
        None => format!("{} {}", hit.entry.kind.header(), hit.entry.title),
    };
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, label.clone()));
    if selected && moved {
        response.scroll_to_me(None);
    }
    response.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(kind: PaletteKind, title: &str, fields: &[&str]) -> PaletteEntry {
        PaletteEntry {
            kind,
            title: title.to_owned(),
            detail: String::new(),
            shortcut: None,
            fields: fields.iter().map(|f| (*f).to_owned()).collect(),
            action: PaletteAction::Command(AppCommand::About),
        }
    }

    fn sample() -> Vec<PaletteEntry> {
        vec![
            entry(PaletteKind::Component, "R1", &["R1", "330", "Resistor"]),
            entry(PaletteKind::Component, "R10", &["R10", "1k", "Resistor"]),
            entry(PaletteKind::Component, "D1", &["D1", "Red LED"]),
            entry(PaletteKind::Net, "led_a", &["led_a", "LED anode"]),
            entry(PaletteKind::Net, "gpio8", &["gpio8", "GPIO8"]),
            entry(PaletteKind::Circuit, "555 astable flasher", &["555 astable flasher"]),
            entry(PaletteKind::Command, "Rotate clockwise", &["Rotate clockwise"]),
            entry(PaletteKind::Command, "Run", &["Run"]),
        ]
    }

    fn flat(groups: &[PaletteGroup]) -> Vec<String> {
        groups
            .iter()
            .flat_map(|g| g.items.iter().map(|i| i.entry.title.clone()))
            .collect()
    }

    #[test]
    fn exact_reference_ranks_first_before_prefix_matches() {
        let groups = search(&sample(), "R1");
        assert_eq!(flat(&groups)[0], "R1");
        assert!(flat(&groups).contains(&"R10".to_owned()));
    }

    #[test]
    fn net_demo_and_command_names_rank_first() {
        assert_eq!(flat(&search(&sample(), "led anode"))[0], "led_a");
        assert_eq!(flat(&search(&sample(), "555 astable"))[0], "555 astable flasher");
        assert_eq!(flat(&search(&sample(), "rotate"))[0], "Rotate clockwise");
    }

    #[test]
    fn match_quality_orders_exact_prefix_substring_then_fuzzy() {
        assert_eq!(match_rank("r1", "R1"), Some(MatchRank::Exact));
        assert_eq!(match_rank("r1", "R10"), Some(MatchRank::Prefix));
        assert_eq!(match_rank("anode", "LED anode"), Some(MatchRank::Word));
        assert_eq!(match_rank("node", "LED anode"), Some(MatchRank::Substring));
        assert_eq!(match_rank("rtc", "Rotate clockwise"), Some(MatchRank::Fuzzy));
        assert_eq!(match_rank("xyz", "Rotate clockwise"), None);
        assert!(MatchRank::Exact > MatchRank::Prefix && MatchRank::Prefix > MatchRank::Word);
        assert!(MatchRank::Word > MatchRank::Substring && MatchRank::Substring > MatchRank::Fuzzy);
    }

    #[test]
    fn results_are_grouped_by_kind_with_the_best_group_first() {
        let groups = search(&sample(), "led");
        for g in &groups {
            assert!(g.items.iter().all(|i| i.entry.kind == g.kind));
        }
        let kinds: Vec<_> = groups.iter().map(|g| g.kind).collect();
        let mut unique = kinds.clone();
        unique.dedup();
        assert_eq!(kinds, unique, "each kind appears once");
        assert_eq!(groups[0].kind, PaletteKind::Net, "net label LED anode is a word match");
        let all = search(&sample(), "");
        assert_eq!(flat(&all).len(), sample().len(), "empty query lists everything");
    }

    #[test]
    fn arrows_move_the_selection_and_clamp_at_the_ends() {
        let mut s = PaletteState::default();
        s.open();
        assert_eq!(s.selected, 0);
        s.move_selection(1, 3);
        s.move_selection(1, 3);
        s.move_selection(1, 3);
        assert_eq!(s.selected, 2);
        s.move_selection(-1, 3);
        assert_eq!(s.selected, 1);
        s.move_selection(-1, 0);
        assert_eq!(s.selected, 0);
    }

    #[test]
    fn ctrl_k_opens_only_when_no_text_field_is_being_edited() {
        assert!(shortcut_opens(true, false));
        assert!(!shortcut_opens(true, true), "typing in a text field must not open it");
        assert!(!shortcut_opens(false, false));
    }
}
