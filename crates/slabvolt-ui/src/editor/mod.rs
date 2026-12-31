//! Headless schematic editor document model, typed commands, undo/redo history,
//! parts palette catalog, symbol synthesis, canvas interaction state, properties
//! inspector, view-only groups/layers filter, and atomic canonical file persistence.
//!
//! This module is pure Rust and compiles without the `gui` feature so it can
//! be unit-tested headlessly and reused on `wasm32` or in future crates.

pub mod breadboard;
pub mod canvas;
pub mod checks;
pub mod diff_overlay;
#[cfg(feature = "gui")]
pub mod diff_ui;
pub mod doc;
pub mod examples;
pub mod inspector;
pub mod live_sim;
pub mod onboarding;
pub mod palette;
pub mod synth;
#[cfg(feature = "gui")]
pub mod ui;
pub mod wire;

pub use breadboard::{
    BreadboardDrag, BreadboardEditorState, BreadboardTool, WireBreadboardOutcome, delete_breadboard_selection,
    hit_test_breadboard_component, hit_test_breadboard_jumper, move_component_on_breadboard,
    place_existing_on_breadboard, place_palette_on_breadboard, rotate_selected_on_breadboard,
    unplace_selected_from_breadboard, wire_breadboard_holes,
};
pub use canvas::{
    CanvasTool, EditorState, delete_selected, duplicate_selected, hit_test_box, hit_test_box_filtered, hit_test_ref,
    hit_test_ref_filtered, item_world_bounds, rotate_selected,
};
pub use checks::{
    CheckFinding, CheckSeverity, OperatingPoint, format_solver_error, run_checks, run_checks_with_op,
    run_checks_with_parts,
};
pub use diff_overlay::{DiffFocusTarget, DiffOverlayModel, DiffViewMode, DiffVisualStatus};
pub use doc::{
    CircuitDocument, DEFAULT_HISTORY_LIMIT, DocError, EditCommand, GRID, History, HistoryEntry, MergeKey, PinRef,
    Selection, snap, snap_pt,
};
pub use inspector::{
    GroupFilter, GroupMode, InspectorTarget, ParamField, VariantMatch, VariantPreview, add_group,
    component_param_fields, format_si_input, format_si_value, format_zar, inspect_target, match_component_variant,
    parse_groups_csv, parse_si_value, part_variants, ref_groups, remove_group, rename_net, rename_ref,
    select_component_variant, set_component_param_from_str, set_groups, set_item_rotation, set_label_rotation,
    set_symbol_net, update_label,
};
pub use live_sim::{EditKind, LIVE_SIM_DEBOUNCE, LiveSimScheduler, LiveSimStatus, SimMode};
pub use palette::{PaletteCatalog, PaletteCategory, PaletteEntry, PaletteItemKind, catalog};
pub use synth::{build_component_entry, build_symbol_entry, ref_prefix_from_ref, synthesize_schematic};
pub use wire::{
    LABEL_HIT_RADIUS, LabelPlaceOutcome, PIN_HIT_RADIUS, PinHit, RouteReport, WAYPOINT_HIT_RADIUS, WIRE_HIT_RADIUS,
    WireClickOutcome, WireSegmentHit, WireStart, autoroute_net, hit_test_label, hit_test_pin, hit_test_waypoint,
    hit_test_wire_segment, label_preview_hint, pin_world_pos, place_label_at, route_document, segment_drag_waypoints,
    wire_click, wire_preview_polyline,
};

pub use examples::{EXAMPLES, ExampleDifficulty, ExampleEntry, example};
pub use onboarding::{OnboardingAction, OnboardingState, QUICK_START_STEPS, QuickStartStep};
