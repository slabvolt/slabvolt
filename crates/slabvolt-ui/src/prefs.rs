//! Persistent desktop preferences (config file in the platform config directory).
//!
//! eframe storage is not enabled in this build, so preferences are stored as a
//! small TOML file using crates already in the workspace (`serde`, `toml`).

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// On-disk desktop preferences.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AppPrefs {
    /// When `true`, the desktop app plays the EILIi load screen on startup.
    ///
    /// `--no-splash` and `OF_NO_SPLASH` still skip the splash for that run
    /// without changing this value.
    #[serde(default = "default_true")]
    pub show_startup_animation: bool,
    /// Moving-current wires on the schematic (COD-13); off by default.
    #[serde(default)]
    pub show_current_flow: bool,
    /// DC values written on the schematic (#213); off by default.
    #[serde(default)]
    pub show_dc_values: bool,
    /// Signal flow logic-level & summary overlay (#74); off by default.
    #[serde(default)]
    pub show_signal_flow: bool,
    /// On-screen frequency threshold (Hz) for automatic summarised mode (#74).
    #[serde(default = "default_signal_flow_threshold_hz")]
    pub signal_flow_threshold_hz: u32,
    /// Hide part references, values and net labels on the schematic (#201);
    /// off by default.
    #[serde(default)]
    pub hide_labels: bool,
    /// The `~` log console.
    #[serde(default)]
    pub console: ConsolePrefs,
    /// Theme and layout (Classic unless the user picks another).
    #[serde(default)]
    pub appearance: AppearancePrefs,
    /// Waveform viewer (scope ring headroom).
    #[serde(default)]
    pub scope: ScopePrefs,
    /// Circuit files opened with Open circuit...
    #[serde(default)]
    pub open: OpenPrefs,
    /// When `true`, skip showing the first-launch editor onboarding panel on startup.
    #[serde(default)]
    pub onboarding_dismissed: bool,
    /// Reduce motion (#200): `Some(true)` or `Some(false)` is the user's own
    /// choice; `None` (unset) follows the system preference where the
    /// platform exposes one. See [`resolve_reduce_motion`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reduce_motion: Option<bool>,
    /// When `true`, the skippable first-run prompt (#226) has been finished or
    /// skipped, so it does not show again.
    #[serde(default)]
    pub first_run_completed: bool,
}

/// The most recent circuit files kept.
pub const MAX_RECENT: usize = 8;

/// Circuit files opened with Open circuit... (newest first).
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenPrefs {
    /// Paths of the files opened last, newest first.
    pub recent: Vec<String>,
}

impl OpenPrefs {
    /// Put path first, once, and keep [MAX_RECENT].
    pub fn remember(&mut self, path: &Path) {
        let path = path.to_string_lossy().into_owned();
        self.recent.retain(|r| *r != path);
        self.recent.insert(0, path);
        self.recent.truncate(MAX_RECENT);
    }

    /// The folder of the file opened last, where the dialog starts.
    pub fn start_dir(&self) -> Option<PathBuf> {
        let last = self.recent.first()?;
        Path::new(last).parent().map(Path::to_path_buf)
    }
}

/// The look of the app. Presentation only: no theme changes a reading.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ThemeKind {
    /// The original look (default).
    #[default]
    Classic,
    /// Optional: near-black page, neutral hard rules and corner brackets,
    /// colour only for data, JetBrains Mono, square corners, no shadows.
    CyberBrutalist,
}

/// How the panels are arranged.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Layout {
    /// The original single scrolling page (default).
    #[default]
    Classic,
    /// A fixed dashboard: top bar, parts library on the left, schematic in
    /// the centre, waveform viewer, bench PSU and BOM on the right, and the
    /// status strip along the bottom.
    Dashboard,
}

impl ThemeKind {
    /// Every theme, in menu order.
    pub const ALL: [Self; 2] = [Self::Classic, Self::CyberBrutalist];

    /// The name stored in `config.toml`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Classic => "classic",
            Self::CyberBrutalist => "cyber-brutalist",
        }
    }

    /// The menu label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Classic => "Classic",
            Self::CyberBrutalist => "Cyber-brutalist",
        }
    }

    /// The theme stored under `name`, if any.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.name() == name)
    }
}

impl Layout {
    /// Every layout, in menu order.
    pub const ALL: [Self; 2] = [Self::Classic, Self::Dashboard];

    /// The name stored in `config.toml`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Classic => "classic",
            Self::Dashboard => "dashboard",
        }
    }

    /// The menu label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Classic => "Classic",
            Self::Dashboard => "Dashboard",
        }
    }

    /// The layout stored under `name`, if any.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.name() == name)
    }
}

/// Theme and layout as stored. Kept as names, so a file with a name this
/// build does not know falls back to Classic without losing other settings.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearancePrefs {
    /// `classic` or `cyber-brutalist`.
    pub theme: String,
    /// `classic` or `dashboard`.
    pub layout: String,
    /// Schematic theme id (#144): `slabvolt` (today's look) or a built-in theme.
    #[serde(default = "default_schematic_theme")]
    pub schematic_theme: String,
    /// Symbol style (#144): `ansi` (ANSI/IEEE 315, today's zigzag) or `iec` (IEC 60617).
    #[serde(default = "default_symbol_style")]
    pub symbol_style: String,
}

fn default_schematic_theme() -> String {
    "slabvolt".to_owned()
}

fn default_symbol_style() -> String {
    "ansi".to_owned()
}

impl Default for AppearancePrefs {
    fn default() -> Self {
        Self::new(ThemeKind::default(), Layout::default())
    }
}

impl AppearancePrefs {
    /// Store `theme` and `layout`.
    pub fn new(theme: ThemeKind, layout: Layout) -> Self {
        Self {
            theme: theme.name().to_owned(),
            layout: layout.name().to_owned(),
            schematic_theme: default_schematic_theme(),
            symbol_style: default_symbol_style(),
        }
    }

    /// The theme; an unknown name is Classic.
    pub fn theme(&self) -> ThemeKind {
        ThemeKind::from_name(&self.theme).unwrap_or_default()
    }

    /// The layout; an unknown name is Classic.
    pub fn layout(&self) -> Layout {
        Layout::from_name(&self.layout).unwrap_or_default()
    }
}

/// Waveform-viewer settings.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScopePrefs {
    /// Capacity multiplier for rings that also record exact PWM-edge samples
    /// (default [`slabvolt_instruments::ring::EVENT_HEADROOM`], 1 to
    /// [`slabvolt_instruments::ring::EVENT_HEADROOM_MAX`]). Raise it when the
    /// status strip says a scope trace is dropping history.
    pub event_headroom: usize,
}

impl Default for ScopePrefs {
    fn default() -> Self {
        Self {
            event_headroom: slabvolt_instruments::ring::EVENT_HEADROOM,
        }
    }
}

impl ScopePrefs {
    /// The stored multiplier, or the default when the file's value is out of range.
    pub fn event_headroom(&self) -> usize {
        slabvolt_instruments::ring::checked_event_headroom(self.event_headroom)
            .unwrap_or(slabvolt_instruments::ring::EVENT_HEADROOM)
    }
}

/// Log console settings (see [`crate::console::log::Settings`]).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConsolePrefs {
    /// Ring buffer size (entries).
    pub max_entries: usize,
    /// Memory for state snapshots (MB), for time travel.
    pub snapshot_budget_mb: u32,
    /// Interval between state snapshots (ms).
    pub snapshot_interval_ms: u32,
    /// The least serious level recorded: trace, debug, info, warn or error.
    pub capture_level: String,
    /// Panel width (points).
    pub width: u32,
}

impl Default for ConsolePrefs {
    fn default() -> Self {
        Self::from_settings(crate::console::log::Settings::default(), crate::console::DEFAULT_WIDTH)
    }
}

impl ConsolePrefs {
    /// Settings and panel width as stored.
    pub fn from_settings(s: crate::console::log::Settings, width: f32) -> Self {
        Self {
            max_entries: s.max_entries,
            snapshot_budget_mb: s.snapshot_budget_mb,
            snapshot_interval_ms: s.snapshot_interval_ms,
            capture_level: s.capture_level.name().to_owned(),
            width: width.round().max(0.0) as u32,
        }
    }

    /// The settings; an unknown level falls back to the default.
    pub fn settings(&self) -> crate::console::log::Settings {
        let d = crate::console::log::Settings::default();
        crate::console::log::Settings {
            max_entries: self.max_entries,
            snapshot_budget_mb: self.snapshot_budget_mb,
            snapshot_interval_ms: self.snapshot_interval_ms,
            capture_level: crate::console::log::Level::from_name(&self.capture_level).unwrap_or(d.capture_level),
        }
    }

    /// Panel width (points).
    pub fn width(&self) -> f32 {
        self.width as f32
    }
}

fn default_true() -> bool {
    true
}

fn default_signal_flow_threshold_hz() -> u32 {
    30
}

impl Default for AppPrefs {
    fn default() -> Self {
        Self {
            show_startup_animation: true,
            show_current_flow: false,
            show_dc_values: false,
            show_signal_flow: false,
            signal_flow_threshold_hz: default_signal_flow_threshold_hz(),
            hide_labels: false,
            console: ConsolePrefs::default(),
            appearance: AppearancePrefs::default(),
            scope: ScopePrefs::default(),
            open: OpenPrefs::default(),
            onboarding_dismissed: false,
            reduce_motion: None,
            first_run_completed: false,
        }
    }
}

/// Directory that holds [`config_path`], if the platform gives us one.
pub fn config_dir() -> Option<PathBuf> {
    #[cfg(target_arch = "wasm32")]
    {
        None
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let dir = native_config_dir("Slabvolt", "slabvolt")?;
        static MIGRATE: std::sync::Once = std::sync::Once::new();
        MIGRATE.call_once(|| {
            if let Some(legacy) = native_config_dir("Ohmforge", "ohmforge")
                && let Err(err) = migrate_legacy_dir(&legacy, &dir)
            {
                eprintln!(
                    "Slabvolt preferences: could not copy {} to {}: {err}",
                    legacy.display(),
                    dir.display()
                );
            }
        });
        Some(dir)
    }
}

/// `config.toml` inside [`config_dir`].
pub fn config_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("config.toml"))
}

#[cfg(not(target_arch = "wasm32"))]
/// The platform config folder for an app named `name` (`lower` on Linux).
fn native_config_dir(name: &str, lower: &str) -> Option<PathBuf> {
    let _ = (name, lower);
    #[cfg(target_os = "windows")]
    {
        let appdata = std::env::var_os("APPDATA")?;
        Some(PathBuf::from(appdata).join(name))
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")?;
        Some(PathBuf::from(home).join("Library/Application Support").join(name))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            Some(PathBuf::from(xdg).join(lower))
        } else {
            let home = std::env::var_os("HOME")?;
            Some(PathBuf::from(home).join(".config").join(lower))
        }
    }
}

/// First run after the rename: when `new` does not exist yet and the
/// pre-rename folder `old` does, copy `old` (files and subfolders) to `new`
/// so the user's settings carry over. The old folder is left in place.
/// Returns whether anything was copied.
fn migrate_legacy_dir(old: &Path, new: &Path) -> std::io::Result<bool> {
    if new.exists() || !old.is_dir() {
        return Ok(false);
    }
    copy_dir(old, new)?;
    Ok(true)
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}
/// Load preferences from `path`, or the defaults when the file is missing or invalid.
pub fn load_from(path: &Path) -> AppPrefs {
    let Ok(text) = fs::read_to_string(path) else {
        return AppPrefs::default();
    };
    match toml::from_str::<AppPrefs>(&text) {
        Ok(mut prefs) => {
            if let Err(err) = slabvolt_instruments::ring::checked_event_headroom(prefs.scope.event_headroom) {
                eprintln!("Slabvolt preferences: {err} ({})", path.display());
                prefs.scope.event_headroom = slabvolt_instruments::ring::EVENT_HEADROOM;
            }
            prefs
        }
        Err(err) => {
            eprintln!("Slabvolt preferences: {err} ({})", path.display());
            AppPrefs::default()
        }
    }
}

/// Load from the platform config path, or the defaults.
pub fn load() -> AppPrefs {
    match config_path() {
        Some(path) => load_from(&path),
        None => AppPrefs::default(),
    }
}

/// Write `prefs` to `path`, creating the parent directory when needed.
pub fn save_to(path: &Path, prefs: &AppPrefs) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let text = toml::to_string_pretty(prefs).map_err(std::io::Error::other)?;
    fs::write(path, text)
}

/// Save to the platform config path.
pub fn save(prefs: &AppPrefs) -> std::io::Result<()> {
    let Some(path) = config_path() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no platform config directory",
        ));
    };
    save_to(&path, prefs)
}

/// Play the splash unless a command-line or environment override blocks it, or
/// the user has turned the persistent setting off. Always false while
/// [`crate::splash::ENABLED`] is off.
pub fn should_play_splash(cli_no_splash: bool, show_startup_animation: bool) -> bool {
    crate::splash::ENABLED && splash_choice(cli_no_splash, crate::splash::blocked_by_env(), show_startup_animation)
}

/// Whether reduce motion is on: the user's saved choice, or `system` (see
/// [`system_prefers_reduced_motion`]) while the user has not chosen.
pub fn resolve_reduce_motion(choice: Option<bool>, system: bool) -> bool {
    choice.unwrap_or(system)
}

/// The system "reduce motion" preference, where the platform exposes one:
/// `prefers-reduced-motion: reduce` on the web. Desktop platforms are not
/// queried, so it is `false` there.
pub fn system_prefers_reduced_motion() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        web_sys::window()
            .and_then(|w| w.match_media("(prefers-reduced-motion: reduce)").ok().flatten())
            .is_some_and(|m| m.matches())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        false
    }
}

/// Whether the startup animation may play: `plays` is [`should_play_splash`]'s
/// answer, and reduce motion skips it.
pub fn splash_allowed(plays: bool, reduce_motion: bool) -> bool {
    plays && !reduce_motion
}

/// Pure policy used by [`should_play_splash`]. `env_blocked` is [`crate::splash::blocked_by_env`].
pub fn splash_choice(cli_no_splash: bool, env_blocked: bool, show_startup_animation: bool) -> bool {
    !cli_no_splash && !env_blocked && show_startup_animation
}

#[cfg(test)]
mod tests {
    #[test]
    fn onboarding_dismissed_defaults_false_and_roundtrips() {
        let def = AppPrefs::default();
        assert!(!def.onboarding_dismissed);
        let parsed: AppPrefs = toml::from_str("").expect("empty prefs");
        assert!(!parsed.onboarding_dismissed);
        let mut modified = def;
        modified.onboarding_dismissed = true;
        let text = toml::to_string(&modified).expect("serialize");
        let back: AppPrefs = toml::from_str(&text).expect("roundtrip");
        assert!(back.onboarding_dismissed);
    }
    #[test]
    fn first_run_completed_defaults_false_and_roundtrips() {
        let def = AppPrefs::default();
        assert!(!def.first_run_completed, "a fresh install shows the first-run prompt");
        let parsed: AppPrefs = toml::from_str("onboarding_dismissed = true").expect("older prefs");
        assert!(
            !parsed.first_run_completed,
            "prefs saved before #226 still show it once"
        );
        let mut modified = def;
        modified.first_run_completed = true;
        let text = toml::to_string(&modified).expect("serialize");
        let back: AppPrefs = toml::from_str(&text).expect("roundtrip");
        assert!(back.first_run_completed);
    }
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_prefs_path(name: &str) -> PathBuf {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("slabvolt-prefs-test-{name}-{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir.join("config.toml")
    }

    /// The first run after the rename copies the old Ohmforge folder
    /// (files and subfolders) into the new Slabvolt one, once.
    #[test]
    fn legacy_prefs_folder_is_copied_once() {
        let root = temp_prefs_path("migrate").parent().unwrap().to_path_buf();
        let old = root.join("Ohmforge");
        let new = root.join("Slabvolt");
        fs::create_dir_all(old.join("themes")).unwrap();
        fs::write(old.join("config.toml"), "show_startup_animation = false\n").unwrap();
        fs::write(old.join("themes").join("mine.toml"), "x = 1\n").unwrap();

        assert!(migrate_legacy_dir(&old, &new).unwrap());
        assert!(!load_from(&new.join("config.toml")).show_startup_animation);
        assert!(new.join("themes").join("mine.toml").is_file());
        assert!(old.join("config.toml").is_file(), "the old folder stays");

        // Already migrated: a later change in the old folder is not copied.
        fs::write(old.join("config.toml"), "show_startup_animation = true\n").unwrap();
        assert!(!migrate_legacy_dir(&old, &new).unwrap());
        assert!(!load_from(&new.join("config.toml")).show_startup_animation);

        // Nothing to migrate.
        assert!(!migrate_legacy_dir(&root.join("missing"), &root.join("other")).unwrap());
        assert!(!root.join("other").exists());
        let _ = fs::remove_dir_all(&root);
    }
    #[test]
    fn missing_file_uses_defaults() {
        let path = temp_prefs_path("missing");
        assert!(!path.exists());
        assert_eq!(load_from(&path), AppPrefs::default());
        assert!(AppPrefs::default().show_startup_animation);
    }

    #[test]
    fn round_trip_false() {
        let path = temp_prefs_path("roundtrip");
        let prefs = AppPrefs {
            show_startup_animation: false,
            ..AppPrefs::default()
        };
        save_to(&path, &prefs).unwrap();
        assert_eq!(load_from(&path), prefs);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("show_startup_animation"));
        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(path.parent().unwrap());
    }

    #[test]
    fn console_settings_round_trip_and_old_files_get_defaults() {
        use crate::console::log::{Level, Settings};
        let path = temp_prefs_path("console");
        let s = Settings {
            max_entries: 2_500,
            snapshot_budget_mb: 128,
            snapshot_interval_ms: 250,
            capture_level: Level::Warn,
        };
        let prefs = AppPrefs {
            console: ConsolePrefs::from_settings(s, 640.0),
            ..AppPrefs::default()
        };
        save_to(&path, &prefs).unwrap();
        let back = load_from(&path);
        assert_eq!(back.console.settings(), s);
        assert_eq!(back.console.width(), 640.0);
        // A file from before the console has none of its keys.
        fs::write(&path, "show_startup_animation = false\n").unwrap();
        assert_eq!(load_from(&path).console.settings(), Settings::default());
        // An unknown level keeps the rest.
        fs::write(&path, "[console]\nmax_entries = 500\ncapture_level = \"loud\"\n").unwrap();
        let c = load_from(&path).console.settings();
        assert_eq!(
            (c.max_entries, c.capture_level),
            (500, Settings::default().capture_level)
        );
        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(path.parent().unwrap());
    }

    #[test]
    fn the_default_look_is_classic_and_old_files_keep_it() {
        let d = AppPrefs::default();
        assert_eq!(
            (d.appearance.theme(), d.appearance.layout()),
            (ThemeKind::Classic, Layout::Classic)
        );
        let path = temp_prefs_path("appearance-old");
        fs::write(&path, "show_startup_animation = false\n").unwrap();
        let back = load_from(&path);
        assert_eq!(back.appearance, AppearancePrefs::default());
        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(path.parent().unwrap());
    }

    #[test]
    fn theme_and_layout_round_trip() {
        let path = temp_prefs_path("appearance");
        let prefs = AppPrefs {
            appearance: AppearancePrefs::new(ThemeKind::CyberBrutalist, Layout::Dashboard),
            ..AppPrefs::default()
        };
        save_to(&path, &prefs).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("theme = \"cyber-brutalist\""), "{text}");
        assert!(text.contains("layout = \"dashboard\""), "{text}");
        let back = load_from(&path);
        assert_eq!(back, prefs);
        assert_eq!(
            (back.appearance.theme(), back.appearance.layout()),
            (ThemeKind::CyberBrutalist, Layout::Dashboard)
        );
        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(path.parent().unwrap());
    }

    #[test]
    fn an_unknown_theme_is_classic_and_keeps_the_other_settings() {
        let path = temp_prefs_path("appearance-unknown");
        fs::write(
            &path,
            "show_startup_animation = false\n[appearance]\ntheme = \"vaporwave\"\nlayout = \"dashboard\"\n",
        )
        .unwrap();
        let back = load_from(&path);
        assert!(!back.show_startup_animation);
        assert_eq!(back.appearance.theme(), ThemeKind::Classic);
        assert_eq!(back.appearance.layout(), Layout::Dashboard);
        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(path.parent().unwrap());
    }

    #[test]
    fn current_flow_is_off_by_default_and_round_trips() {
        let path = temp_prefs_path("current-flow");
        assert!(!AppPrefs::default().show_current_flow);
        // A file from before the setting keeps it off.
        fs::write(&path, "show_startup_animation = true\n").unwrap();
        assert!(!load_from(&path).show_current_flow);
        let prefs = AppPrefs {
            show_current_flow: true,
            ..AppPrefs::default()
        };
        save_to(&path, &prefs).unwrap();
        assert_eq!(load_from(&path), prefs);
        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(path.parent().unwrap());
    }

    #[test]
    fn invalid_file_uses_defaults() {
        let path = temp_prefs_path("invalid");
        fs::write(&path, "this is not toml {").unwrap();
        assert_eq!(load_from(&path), AppPrefs::default());
        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(path.parent().unwrap());
    }

    #[test]
    fn unknown_keys_are_ignored() {
        let path = temp_prefs_path("extra");
        fs::write(&path, "show_startup_animation = false\nfuture_flag = 1\n").unwrap();
        assert!(!load_from(&path).show_startup_animation);
        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(path.parent().unwrap());
    }

    #[test]
    fn the_old_circuit_files_key_is_ignored() {
        // E4c's preview setting; the circuit files are the only path since E4d.
        let path = temp_prefs_path("old-circuit-files");
        fs::write(&path, "show_startup_animation = false\ncircuit_files = true\n").unwrap();
        assert_eq!(
            load_from(&path),
            AppPrefs {
                show_startup_animation: false,
                ..AppPrefs::default()
            }
        );
        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(path.parent().unwrap());
    }

    #[test]
    fn scope_event_headroom_defaults_to_three_and_round_trips() {
        let path = temp_prefs_path("scope-headroom");
        assert_eq!(
            AppPrefs::default().scope.event_headroom(),
            slabvolt_instruments::ring::EVENT_HEADROOM
        );
        // A file from before the setting keeps the default.
        fs::write(&path, "show_startup_animation = false\n").unwrap();
        let old = load_from(&path);
        assert!(!old.show_startup_animation);
        assert_eq!(old.scope.event_headroom(), slabvolt_instruments::ring::EVENT_HEADROOM);
        let prefs = AppPrefs {
            scope: ScopePrefs { event_headroom: 8 },
            ..AppPrefs::default()
        };
        save_to(&path, &prefs).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("[scope]"), "{text}");
        assert!(text.contains("event_headroom = 8"), "{text}");
        assert_eq!(load_from(&path), prefs);
        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(path.parent().unwrap());
    }

    #[test]
    fn scope_event_headroom_out_of_range_keeps_the_other_settings() {
        let path = temp_prefs_path("scope-headroom-bad");
        fs::write(&path, "show_startup_animation = false\n[scope]\nevent_headroom = 0\n").unwrap();
        let back = load_from(&path);
        assert!(!back.show_startup_animation);
        assert_eq!(back.scope.event_headroom(), slabvolt_instruments::ring::EVENT_HEADROOM);
        fs::write(&path, "show_startup_animation = false\n[scope]\nevent_headroom = 99\n").unwrap();
        let back = load_from(&path);
        assert!(!back.show_startup_animation);
        assert_eq!(back.scope.event_headroom(), slabvolt_instruments::ring::EVENT_HEADROOM);
        let err = slabvolt_instruments::ring::checked_event_headroom(0).unwrap_err();
        assert!(err.contains("[scope] event_headroom"), "{err}");
        assert!(err.contains("got 0"), "{err}");
        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(path.parent().unwrap());
    }

    #[test]
    fn flags_override_the_setting_without_needing_it_off() {
        assert!(splash_choice(false, false, true));
        assert!(!splash_choice(true, false, true));
        assert!(!splash_choice(false, true, true));
        assert!(!splash_choice(false, false, false));
        assert!(!splash_choice(true, true, true));
        assert!(!splash_choice(true, false, false));
    }

    #[test]
    fn startup_animation_stays_off_until_reenabled() {
        assert!(
            !should_play_splash(false, true),
            "startup animation is disabled until a new one lands"
        );
    }

    /// The recent files keep the newest first, once each, up to the limit,
    /// and an older config file without them still loads.
    #[test]
    fn recent_circuit_files_are_newest_first_and_bounded() {
        let mut open = OpenPrefs::default();
        assert_eq!(open.start_dir(), None);
        for i in 0..MAX_RECENT + 3 {
            open.remember(Path::new(&format!("dir{i}/f{i}.circuit.toml")));
        }
        open.remember(Path::new("dir5/f5.circuit.toml"));
        assert_eq!(open.recent.len(), MAX_RECENT);
        assert_eq!(open.recent[0], "dir5/f5.circuit.toml");
        assert_eq!(open.recent.iter().filter(|r| *r == "dir5/f5.circuit.toml").count(), 1);
        assert_eq!(open.start_dir(), Some(PathBuf::from("dir5")));

        let dir = std::env::temp_dir().join(format!("slabvolt-open-prefs-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, "show_current_flow = true\n").unwrap();
        assert!(load_from(&path).open.recent.is_empty());
        save_to(
            &path,
            &AppPrefs {
                open: open.clone(),
                ..AppPrefs::default()
            },
        )
        .unwrap();
        assert_eq!(load_from(&path).open, open);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_dc_values_overlay_is_off_by_default_and_saved_with_the_view_preferences() {
        assert!(!AppPrefs::default().show_dc_values);
        let dir = std::env::temp_dir().join(format!("slabvolt-dc-prefs-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        // An older file without the key keeps the overlay off.
        std::fs::write(
            &path,
            "show_current_flow = true
",
        )
        .unwrap();
        let old = load_from(&path);
        assert!(!old.show_dc_values && old.show_current_flow);
        save_to(
            &path,
            &AppPrefs {
                show_dc_values: true,
                ..AppPrefs::default()
            },
        )
        .unwrap();
        let back = load_from(&path);
        assert!(back.show_dc_values);
        assert!(!back.show_current_flow);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reduce_motion_is_unset_by_default_and_saved_with_the_other_preferences() {
        assert_eq!(AppPrefs::default().reduce_motion, None, "unset follows the system");
        let old: AppPrefs = toml::from_str("show_current_flow = true").expect("older file");
        assert_eq!(old.reduce_motion, None);
        let dir = std::env::temp_dir().join(format!("slabvolt-reduce-motion-prefs-{}", std::process::id()));
        let path = dir.join("config.toml");
        for choice in [Some(true), Some(false)] {
            save_to(
                &path,
                &AppPrefs {
                    reduce_motion: choice,
                    ..AppPrefs::default()
                },
            )
            .unwrap();
            assert_eq!(load_from(&path).reduce_motion, choice);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reduce_motion_follows_the_system_until_the_user_chooses() {
        assert!(
            resolve_reduce_motion(None, true),
            "unset follows a system that asks for less motion"
        );
        assert!(!resolve_reduce_motion(None, false));
        assert!(
            !resolve_reduce_motion(Some(false), true),
            "the user's off wins over the system"
        );
        assert!(
            resolve_reduce_motion(Some(true), false),
            "the user's on wins over the system"
        );
    }

    #[test]
    fn reduce_motion_skips_the_startup_animation() {
        assert!(splash_allowed(true, false));
        assert!(!splash_allowed(true, true), "reduce motion skips the startup animation");
        assert!(!splash_allowed(false, false));
    }

    #[test]
    fn hide_labels_is_off_by_default_and_saved_with_the_view_preferences() {
        assert!(!AppPrefs::default().hide_labels);
        let dir = std::env::temp_dir().join(format!("slabvolt-label-prefs-{}", std::process::id()));
        let path = dir.join("config.toml");
        std::fs::create_dir_all(&dir).unwrap();
        // An older file without the key keeps the labels shown.
        std::fs::write(&path, "show_dc_values = true\n").unwrap();
        let old = load_from(&path);
        assert!(!old.hide_labels && old.show_dc_values);
        save_to(
            &path,
            &AppPrefs {
                hide_labels: true,
                ..AppPrefs::default()
            },
        )
        .unwrap();
        let back = load_from(&path);
        assert!(back.hide_labels);
        assert!(!back.show_dc_values);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
