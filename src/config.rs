use crate::*;

// ─────────────────────────────────────────────────────────────────────
// Config
// ─────────────────────────────────────────────────────────────────────
// Everything fancy is opt-in. Default output is plain ASCII with color
// on numeric values only (percentages, ages). Config file lives at
// ~/.config/claude-statusline-rust/config.json; env vars override.

#[derive(Deserialize, Debug, Clone)]
pub(crate) struct Config {
    #[serde(default)]
    pub(crate) bar: bool,
    #[serde(default)]
    pub(crate) glyphs: bool,
    #[serde(default = "default_true")]
    pub(crate) color: bool,
    /// Residue line: how many recent user turns to show with their context
    /// cost (`res: +84k +3.1k ...`). 0 (the default) hides the line. Any JSON
    /// value is accepted here, a number or a numeric string, and clamped in
    /// code to 0..=RESIDUE_MAX by residue_turns(); anything else means 0. A
    /// bad value never fails the whole config and drops the other settings.
    /// The numbers sum to less than the ctx figure by the fixed baseline that
    /// ctx adds for the system prompt and tools.
    #[serde(default)]
    pub(crate) residue: serde_json::Value,
    /// Where metrics go. Unset: `~/.config/dbg/statusline-metrics.db` with
    /// WAL, as always. Set (or `CSR_METRICS_DB`): that file, opened with the
    /// `unix-dotfile` VFS and a DELETE journal, so it may live on a network
    /// or virtiofs mount that rejects SQLite's default locks. `~` and `~/`
    /// expand; a relative path is taken from $HOME, never from the working
    /// directory. The lock is a `<file>.lock` directory. A render that cannot
    /// take it within the busy timeout skips its row and says so once on
    /// stderr; it never removes a lock, because a lock that looks stale may
    /// belong to a slow writer, and removing it corrupts the database. A lock
    /// left by a killed process is cleared by whoever owns the file, when
    /// nothing can be writing.
    #[serde(default)]
    pub(crate) metrics_db: Option<String>,
    /// Prompt cache segment on the ctx line (`cache 98% warm 1h, cold in 42m`).
    /// On by default; `cache: false` or `CSR_CACHE=0` hides it.
    #[serde(default = "default_true")]
    pub(crate) cache: bool,
    /// The newer hook fields as segments: pace on the rate-limit lines, the
    /// 200k+ marker, PR state on the git line, effort, fast mode, session and
    /// worktree names on the misc line. On by default; `extras: false` or
    /// `CSR_EXTRAS=0` hides them all.
    #[serde(default = "default_true")]
    pub(crate) extras: bool,
    /// Voice segment from claude-code-tts's voice card (`voice: narrator 2.0x`),
    /// shown only when a card exists for this session. On by default;
    /// `voice: false` or `CSR_VOICE=0` hides it.
    #[serde(default = "default_true")]
    pub(crate) voice: bool,
    /// `"multi"` (the default) prints one row per kind of information;
    /// `"one"` joins them into a single row, dropping the least important
    /// pieces to fit the terminal width. `CSR_LINES=one|multi` overrides.
    /// Anything else is ignored rather than failing the whole config.
    #[serde(default, deserialize_with = "lenient")]
    pub(crate) lines: Option<LineMode>,
    /// Tokens Claude Code keeps free when it compacts the context on its
    /// own (default 33000). The ctx row shows `compact in Nk` when the
    /// context is within 20% of the window of that point. A negative value
    /// switches the marker off. `CSR_COMPACT_RESERVE` overrides; a value
    /// that is not a whole number is ignored.
    #[serde(default, deserialize_with = "lenient")]
    pub(crate) compact_reserve: Option<i64>,
    /// Activity line from the session transcript: tool calls this turn,
    /// sub-agents running and done, todo progress. On by default;
    /// `activity: false` or `CSR_ACTIVITY=0` hides it.
    #[serde(default = "default_true")]
    pub(crate) activity: bool,
    /// Fuel file: each render that has context numbers writes them to this
    /// path as JSON (`used_pct`, `used_tokens`, `window_tokens`, `session_id`,
    /// `as_of`, `source`), atomically and mode 0644, so another program can
    /// see how full the context is. Unset (the default) writes nothing.
    /// `CSR_FUEL_FILE` overrides; paths expand as `metrics_db` does.
    #[serde(default)]
    pub(crate) fuel_file: Option<String>,
    /// Extra string fields for the fuel file, such as `{"room": "a"}`.
    /// `CSR_FUEL_LABELS=room=a,house=b` overrides. A label never replaces a
    /// measured field.
    #[serde(default, deserialize_with = "fuel_labels_de")]
    pub(crate) fuel_labels: Vec<(String, String)>,
    /// Sandbox identity as the first piece of the project row
    /// (`claude·sandboxes` from `SANDBOX_NAME=owner--claude--sandboxes`),
    /// shown only when `SANDBOX_NAME` is set. On by default;
    /// `identity: false` or `CSR_IDENTITY=0` hides it.
    #[serde(default = "default_true")]
    pub(crate) identity: bool,
    /// Seconds a git reading is reused for (see `git_info_cached`). Unset:
    /// GIT_TTL_DEFAULT. 0 or less reads the repository on every render.
    /// `CSR_GIT_TTL` overrides.
    #[serde(default)]
    pub(crate) git_ttl: Option<i64>,
    /// A behind count at or past this many commits is drawn red, under it
    /// amber. Unset: BEHIND_RED_DEFAULT. `CSR_BEHIND_RED` overrides.
    #[serde(default)]
    pub(crate) behind_red: Option<i64>,
    /// Seconds the `mem:` sizes are reused for (see `memory_bytes_cached`).
    /// Unset: MEMORY_TTL_DEFAULT. 0 or less walks on every render.
    /// `CSR_MEMORY_TTL` overrides.
    #[serde(default)]
    pub(crate) memory_ttl: Option<i64>,
    /// Files of badges to show first on the misc line (see `badges.rs`): a
    /// list of paths, or one comma-separated string. `CSR_BADGES` (comma-
    /// separated) overrides; paths resolve like `metrics_db`.
    #[serde(default, deserialize_with = "badges_de")]
    pub(crate) badges: Vec<String>,
}

/// Behind counts from here up are red: a branch this far from the remote is
/// one to rebase or fetch before starting work on it.
pub(crate) const BEHIND_RED_DEFAULT: i64 = 50;

/// `fuel_labels` from a JSON object of strings; any other shape is no labels,
/// never a failed config.
fn fuel_labels_de<'de, D>(d: D) -> Result<Vec<(String, String)>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_object()
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default())
}

/// Longest residue window; past ten turns the line stops being readable.
pub(crate) const RESIDUE_MAX: i64 = 10;

pub(crate) fn clamp_residue(n: i64) -> usize {
    n.clamp(0, RESIDUE_MAX) as usize
}

/// Turns in the residue window from any JSON value: 6, 6.0, "6", 300 (10),
/// -1 (0), 1e30 (10), "x" (0), null (0).
pub(crate) fn residue_turns(v: &serde_json::Value) -> usize {
    use serde_json::Value;
    let n: Option<f64> = match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    };
    match n {
        Some(f) if f.is_finite() => clamp_residue(f.clamp(0.0, RESIDUE_MAX as f64) as i64),
        _ => 0,
    }
}

pub(crate) fn default_true() -> bool {
    true
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bar: false,
            glyphs: false,
            color: true,
            residue: serde_json::Value::from(0),
            metrics_db: None,
            cache: true,
            extras: true,
            voice: true,
            lines: None,
            compact_reserve: None,
            activity: true,
            fuel_file: None,
            fuel_labels: Vec::new(),
            identity: true,
            git_ttl: None,
            behind_red: None,
            memory_ttl: None,
            badges: Vec::new(),
        }
    }
}

pub(crate) fn truthy(s: &str) -> bool {
    matches!(s.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
}

impl Config {
    pub(crate) fn load() -> Self {
        let mut cfg = Self::from_file().unwrap_or_default();
        if let Ok(v) = std::env::var("CSR_BAR") {
            cfg.bar = truthy(&v);
        }
        if let Ok(v) = std::env::var("CSR_GLYPHS") {
            cfg.glyphs = truthy(&v);
        }
        // Standard NO_COLOR convention disables color whenever set (even empty).
        if std::env::var_os("NO_COLOR").is_some() {
            cfg.color = false;
        }
        if let Ok(v) = std::env::var("CSR_COLOR") {
            cfg.color = truthy(&v);
        }
        if let Ok(v) = std::env::var("CSR_RESIDUE") {
            cfg.residue = serde_json::Value::from(v);
        }
        if let Ok(v) = std::env::var("CSR_CACHE") {
            cfg.cache = truthy(&v);
        }
        if let Ok(v) = std::env::var("CSR_EXTRAS") {
            cfg.extras = truthy(&v);
        }
        if let Ok(v) = std::env::var("CSR_VOICE") {
            cfg.voice = truthy(&v);
        }
        if let Ok(v) = std::env::var("CSR_LINES")
            && let Some(mode) = LineMode::parse(&v)
        {
            cfg.lines = Some(mode);
        }
        if let Ok(v) = std::env::var("CSR_COMPACT_RESERVE")
            && let Ok(n) = v.trim().parse::<i64>()
        {
            cfg.compact_reserve = Some(n);
        }
        if let Ok(v) = std::env::var("CSR_ACTIVITY") {
            cfg.activity = truthy(&v);
        }
        if let Ok(v) = std::env::var("CSR_FUEL_FILE") {
            cfg.fuel_file = Some(v);
        }
        if let Ok(v) = std::env::var("CSR_FUEL_LABELS") {
            cfg.fuel_labels = parse_labels(&v);
        }
        if let Ok(v) = std::env::var("CSR_IDENTITY") {
            cfg.identity = truthy(&v);
        }
        if let Ok(v) = std::env::var("CSR_GIT_TTL")
            && let Ok(n) = v.trim().parse::<i64>()
        {
            cfg.git_ttl = Some(n);
        }
        if let Ok(v) = std::env::var("CSR_BEHIND_RED")
            && let Ok(n) = v.trim().parse::<i64>()
        {
            cfg.behind_red = Some(n);
        }
        if let Ok(v) = std::env::var("CSR_MEMORY_TTL")
            && let Ok(n) = v.trim().parse::<i64>()
        {
            cfg.memory_ttl = Some(n);
        }
        if let Ok(v) = std::env::var("CSR_BADGES") {
            cfg.badges = split_paths(&v);
        }
        cfg.apply_metrics_env(std::env::var("CSR_METRICS_DB").ok());
        cfg.residue = serde_json::Value::from(residue_turns(&cfg.residue) as i64);
        cfg
    }

    pub(crate) fn line_mode(&self) -> LineMode {
        self.lines.unwrap_or_default()
    }

    pub(crate) fn compact_reserve(&self) -> i64 {
        self.compact_reserve.unwrap_or(COMPACT_RESERVE_DEFAULT)
    }

    pub(crate) fn git_ttl(&self) -> i64 {
        self.git_ttl.unwrap_or(GIT_TTL_DEFAULT)
    }

    pub(crate) fn memory_ttl(&self) -> i64 {
        self.memory_ttl.unwrap_or(MEMORY_TTL_DEFAULT)
    }

    pub(crate) fn behind_red(&self) -> i64 {
        self.behind_red.unwrap_or(BEHIND_RED_DEFAULT)
    }

    /// `CSR_METRICS_DB` overrides `metrics_db` from the file; a blank value is
    /// "not set" and leaves the file's value alone.
    pub(crate) fn apply_metrics_env(&mut self, env: Option<String>) {
        if let Some(v) = env
            && !v.trim().is_empty()
        {
            self.metrics_db = Some(v);
        }
        if let Some(p) = &self.metrics_db
            && p.trim().is_empty()
        {
            self.metrics_db = None;
        }
    }

    pub(crate) fn from_file() -> Option<Self> {
        let home = std::env::var("HOME").ok()?;
        let path = format!("{}/.config/claude-statusline-rust/config.json", home);
        let content = std::fs::read_to_string(&path).ok()?;
        serde_json::from_str(&content).ok()
    }
}
