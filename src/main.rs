use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::io::Read;

mod activity;
mod badges;
mod busy;
mod config;
mod extras;
mod flush;
mod fuel;
mod git;
mod identity;
mod input;
mod lines;
mod memory;
mod metrics;
mod render;
mod report;
#[cfg(test)]
mod tests;
mod voice;

use activity::*;
use badges::*;
use busy::*;
use config::*;
use extras::*;
use flush::*;
use fuel::*;
use git::*;
use identity::*;
use input::*;
use lines::*;
use memory::*;
use metrics::*;
use render::*;
use report::*;
use voice::*;

const HELP: &str = "\
claude-statusline-rust: a status line for Claude Code.

Reads the status line hook JSON on stdin and prints the lines on stdout.
Configure it in ~/.claude/settings.json under \"statusLine\".

    --version    print the program name and version
    --flush      copy local metrics rows into a shared recorder database
    --report [WINDOW]
                 print a usage report from the metrics file; WINDOW is 24h
                 (default), 7d or 30d
    --fuel [PATH]
                 print one line from the fuel file at PATH (default: the
                 configured fuel_file): context used, window, and when
    --help       this text

Settings: ~/.config/claude-statusline-rust/config.json, or CSR_* variables.
See README.md for every line, segment and key.";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
        return;
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{HELP}");
        return;
    }
    if args.iter().any(|a| a == "--flush") {
        flush_main();
        return;
    }
    if args.iter().any(|a| a == "--report") {
        report_main(&args);
        return;
    }
    if args.iter().any(|a| a == "--fuel") {
        fuel_main(&args);
        return;
    }
    let mut buf = String::with_capacity(4096);
    if std::io::stdin().read_to_string(&mut buf).is_err() {
        return;
    }

    let data: Input = serde_json::from_str(&buf).unwrap_or_default();
    let cfg = Config::load();

    let width = detect_width();
    let mode = pick_mode(width);
    let bar_width = if mode == Mode::Compact { 8 } else { 16 };

    let (project_dir, current_dir) = dirs(&data);

    let now = now_epoch();
    let home = home_dir().unwrap_or_default();
    // Memory sizes (only if project_dir known).
    let memory = if project_dir.is_empty() {
        (0, 0)
    } else {
        memory_bytes_cached(project_dir, &home, cfg.memory_ttl(), now)
    };
    // Always-on characters: CLAUDE.md chain, imports and the memory index.
    let on = always_on(project_dir, &home);

    let num = ctx_numbers(&data);
    let in_tok = num.in_tok;
    let out_tok = num.out_tok;
    let cap = num.cap;
    let raw_pct = num.raw_pct;
    let cu_ref = data
        .context_window
        .as_ref()
        .and_then(|c| c.current_usage.as_ref());

    // Metrics first, so the residue line can read the row this update wrote.
    // Best-effort: any SQLite failure leaves the display untouched.
    let content = content_tokens(cu_ref);
    let branch = data
        .workspace
        .as_ref()
        .and_then(|w| w.git_worktree.as_deref());
    let row = metrics_row(
        project_dir,
        branch,
        data.model.as_ref().and_then(|m| m.display_name.as_deref()),
        data.session_id.as_deref(),
        data.prompt_id.as_deref(),
        content,
        in_tok,
        out_tok,
        cap,
        raw_pct,
        data.cost.as_ref().and_then(|c| c.total_cost_usd),
        data.rate_limits.as_ref().and_then(|r| r.five_hour.as_ref()),
        data.rate_limits.as_ref().and_then(|r| r.seven_day.as_ref()),
        Some(&on),
    );
    // A busy or locked file, at open or at insert, shows `db:locked` because
    // the stderr line is rarely read. On a shared file the row is kept
    // locally and written by a later render; on the local file it is skipped.
    let (conn, db_locked) = record_render(&cfg, &home, &row);
    record_fuel(&cfg, &home, &data);
    // The residue line reads the metrics file only, not rows still waiting
    // locally: those reach the shared file, ahead of the next render's own
    // row, at the first render that gets the lock, and a render that kept
    // its row back already shows `db:locked`. Merging the two would cost a
    // second query on every render for a gap that closes by itself.
    let residue: Vec<i64> = conn
        .map(
            |conn| match (residue_turns(&cfg.residue), data.session_id.as_deref()) {
                (n, Some(sid)) if n > 0 => residue_deltas(&conn, sid, n).unwrap_or_default(),
                _ => Vec::new(),
            },
        )
        .unwrap_or_default();

    let git_dir = if !current_dir.is_empty() {
        current_dir
    } else {
        project_dir
    };
    let git = if git_dir.is_empty() {
        None
    } else {
        git_info_cached(git_dir, &home, cfg.git_ttl(), now)
    };

    let voice = if cfg.voice {
        voice_session(
            std::env::var("CLAUDE_TTS_SESSION").ok().as_deref(),
            project_dir,
        )
        .and_then(|session| read_voice_card(&voice_card_path(&home, &session)))
        .and_then(|card| voice_segment(&card))
    } else {
        None
    };
    let meeting = if cfg.voice {
        std::fs::read_to_string(playback_path(&home))
            .ok()
            .and_then(|pb| meeting_segment(&pb, &cfg))
    } else {
        None
    };

    // Activity: tools, agents and todo progress of this session, from the
    // tail of the transcript. Any trouble reading it means no row.
    let activity = if cfg.activity {
        data.transcript_path
            .as_deref()
            .and_then(|p| activity_from_path(p, &cfg))
    } else {
        None
    };

    let identity = if cfg.identity {
        std::env::var("SANDBOX_NAME")
            .ok()
            .and_then(|n| parse_identity(&n))
    } else {
        None
    };

    let env = Env {
        mode,
        bar_width,
        memory,
        on_chars: on.chars,
        residue,
        git,
        voice,
        meeting,
        badges: read_badges(&cfg.badges, &home, now),
        activity,
        identity,
        db_locked,
        now,
    };
    let lines = build_lines(&data, &cfg, &env);
    print!("{}", assemble(&lines, &cfg, width));
}
