use crate::*;

// ─────────────────────────────────────────────────────────────────────
// Badges: short words another program wants on the status line, such as
// `transcripts 83%` or `gpg: cold`, read from files that program writes.
// The status line knows nothing about what a badge means; the writer
// decides the text, the level and how long it holds. Each file is one
// badge object or a list of them:
//
//     {"text": "transcripts 83%", "level": "warn", "until": 1794030000}
//
// `level` is `ok` (green), `warn` (amber) or `alert` (red); anything else,
// or none, is uncoloured. `until`, epoch seconds, is optional: a badge
// past it is not shown, so a writer that stops cannot leave a warning up
// for ever. One writer per file means no two writers share a file.
// ─────────────────────────────────────────────────────────────────────

/// Longest badge text shown; longer text is cut with an ellipsis.
pub(crate) const BADGE_MAX_CHARS: usize = 40;
/// Most badges shown, across every file, in the order the files are listed.
pub(crate) const BADGES_MAX: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Level {
    Plain,
    Ok,
    Warn,
    Alert,
}

impl Level {
    fn parse(s: Option<&str>) -> Self {
        match s.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("ok") => Self::Ok,
            Some("warn") => Self::Warn,
            Some("alert") => Self::Alert,
            _ => Self::Plain,
        }
    }

    fn color(self) -> Option<&'static str> {
        match self {
            Self::Plain => None,
            Self::Ok => Some(GREEN),
            Self::Warn => Some(AMBER),
            Self::Alert => Some(ROSE),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Badge {
    pub(crate) text: String,
    pub(crate) level: Level,
}

#[derive(Deserialize)]
struct RawBadge {
    text: Option<String>,
    level: Option<String>,
    until: Option<f64>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawDoc {
    One(RawBadge),
    Many(Vec<RawBadge>),
}

/// The badges in one file's JSON that hold at `now`. A file that does not
/// parse gives none; inside a list, an entry that is not a badge object
/// makes the whole list unreadable, the same rule, never a guess.
pub(crate) fn parse_badges(json: &str, now: i64) -> Vec<Badge> {
    let raws = match serde_json::from_str::<RawDoc>(json) {
        Ok(RawDoc::One(b)) => vec![b],
        Ok(RawDoc::Many(v)) => v,
        Err(_) => return Vec::new(),
    };
    raws.into_iter()
        .filter(|b| b.until.is_none_or(|u| (now as f64) < u))
        .filter_map(|b| {
            let text = clean_badge_text(b.text.as_deref()?);
            (!text.is_empty()).then(|| Badge {
                text,
                level: Level::parse(b.level.as_deref()),
            })
        })
        .collect()
}

/// One line, control characters (an escape sequence included) shown as
/// `?`, surrounding space trimmed, cut at BADGE_MAX_CHARS.
pub(crate) fn clean_badge_text(s: &str) -> String {
    let one: String = s
        .trim()
        .chars()
        .map(|ch| if ch.is_control() { '?' } else { ch })
        .collect();
    truncate(&one, BADGE_MAX_CHARS)
}

/// Every badge from `paths` (resolved like `metrics_db`), file order kept,
/// at most BADGES_MAX. A missing or unreadable file gives none.
pub(crate) fn read_badges(paths: &[String], home: &str, now: i64) -> Vec<Badge> {
    let mut out = Vec::new();
    for raw in paths {
        let Some(path) = resolve_metrics_db(Some(raw), home) else {
            continue;
        };
        if let Ok(json) = std::fs::read_to_string(&path) {
            out.extend(parse_badges(&json, now));
        }
        if out.len() >= BADGES_MAX {
            out.truncate(BADGES_MAX);
            break;
        }
    }
    out
}

/// The badges as one run of text, ` | ` between them, each in its colour.
pub(crate) fn badges_text(badges: &[Badge], cfg: &Config) -> String {
    badges
        .iter()
        .map(|b| match b.level.color() {
            Some(col) => format!("{}{}{}", c(cfg, col), b.text, reset(cfg)),
            None => b.text.clone(),
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

/// `badges` from the config file: a list of path strings, or one string of
/// comma-separated paths. Any other shape is no badges, never a failed
/// config.
pub(crate) fn badges_de<'de, D>(d: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = serde_json::Value::deserialize(d)?;
    Ok(match v {
        serde_json::Value::String(s) => split_paths(&s),
        serde_json::Value::Array(items) => items
            .iter()
            .filter_map(|i| i.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        _ => Vec::new(),
    })
}

/// `a,b , ,c` reads `a`, `b`, `c`.
pub(crate) fn split_paths(s: &str) -> Vec<String> {
    s.split(',')
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain() -> Config {
        Config {
            color: false,
            ..Config::default()
        }
    }

    #[test]
    fn one_badge_or_a_list() {
        let one = parse_badges(r#"{"text":"transcripts 83%","level":"warn"}"#, 0);
        assert_eq!(
            one,
            vec![Badge {
                text: "transcripts 83%".into(),
                level: Level::Warn
            }]
        );
        let many = parse_badges(
            r#"[{"text":"gpg: warm","level":"ok"},{"text":"note"},{"text":"x","level":"ALERT"}]"#,
            0,
        );
        let levels: Vec<Level> = many.iter().map(|b| b.level).collect();
        assert_eq!(levels, vec![Level::Ok, Level::Plain, Level::Alert]);
    }

    #[test]
    fn a_badge_past_its_until_is_not_shown() {
        let doc = r#"{"text":"gpg: cold","level":"warn","until":1000}"#;
        assert_eq!(parse_badges(doc, 999).len(), 1);
        assert!(parse_badges(doc, 1000).is_empty());
    }

    #[test]
    fn bad_input_gives_no_badge() {
        for doc in [
            "",
            "not json",
            "42",
            r#"{"level":"warn"}"#,
            r#"{"text":"   "}"#,
            r#"[{"text":"a"}, 7]"#,
        ] {
            assert!(parse_badges(doc, 0).is_empty(), "{doc:?}");
        }
    }

    #[test]
    fn text_is_one_clean_short_line() {
        assert_eq!(clean_badge_text("  a\x1b[31mb\nc  "), "a?[31mb?c");
        let long = "x".repeat(60);
        let cut = clean_badge_text(&long);
        assert_eq!(cut.chars().count(), BADGE_MAX_CHARS);
        assert!(cut.ends_with('\u{2026}'));
    }

    #[test]
    fn files_are_read_in_order_and_capped() {
        let dir = std::env::temp_dir().join(format!("csr-badges-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.json"), r#"{"text":"first","level":"warn"}"#).unwrap();
        let eight: Vec<String> = (0..8).map(|i| format!(r#"{{"text":"b{i}"}}"#)).collect();
        std::fs::write(dir.join("b.json"), format!("[{}]", eight.join(","))).unwrap();
        let paths = vec![
            dir.join("missing.json").to_string_lossy().to_string(),
            dir.join("a.json").to_string_lossy().to_string(),
            dir.join("b.json").to_string_lossy().to_string(),
        ];
        let got = read_badges(&paths, "/nonexistent-home", 0);
        assert_eq!(got.len(), BADGES_MAX);
        assert_eq!(got[0].text, "first");
        assert_eq!(got[1].text, "b0");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn badges_render_in_their_colours() {
        let badges = vec![
            Badge {
                text: "transcripts 83%".into(),
                level: Level::Warn,
            },
            Badge {
                text: "gpg: warm".into(),
                level: Level::Ok,
            },
        ];
        assert_eq!(
            badges_text(&badges, &plain()),
            "transcripts 83% | gpg: warm"
        );
        let coloured = badges_text(&badges, &Config::default());
        assert!(coloured.starts_with(AMBER), "{coloured:?}");
        assert!(
            coloured.contains(&format!("{GREEN}gpg: warm")),
            "{coloured:?}"
        );
    }

    #[test]
    fn config_takes_a_list_or_a_comma_string() {
        let cfg: Config = serde_json::from_str(r#"{"badges":["~/a.json"," ","/b.json"]}"#).unwrap();
        assert_eq!(cfg.badges, vec!["~/a.json", "/b.json"]);
        let cfg: Config = serde_json::from_str(r#"{"badges":"a.json, b.json"}"#).unwrap();
        assert_eq!(cfg.badges, vec!["a.json", "b.json"]);
        let cfg: Config = serde_json::from_str(r#"{"badges":7,"glyphs":true}"#).unwrap();
        assert!(cfg.badges.is_empty());
        assert!(
            cfg.glyphs,
            "a bad badges value keeps the rest of the config"
        );
    }
}
