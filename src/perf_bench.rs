use std::fs;
use std::time::Instant;

use crate::bridge::client::default_data_dir;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use ratatui::Terminal;

use crate::plugins::{PluginHost, Source, BUILT_IN};
use crate::state::app::{AppState, ToolItemState, TurnState};
use crate::state::history::{self, SessionIndexEntry};
use crate::tui::world_of;
use crate::ui::bar::bar_layout;
use crate::ui::kitty_media::KittyMediaManager;
use crate::ui::timeline::{clear_turn_render_cache, render_timeline};

fn make_heavy_turn(id: &str, tool_count: usize, with_media: bool) -> TurnState {
    let mut turn = TurnState::new(
        id.to_string(),
        format!("Investigate and fix performance issue in {id}"),
    );
    for t in 0..8 {
        let tid = format!("thought-{id}-{t}");
        let body = format!(
            "Analyzing step {t} for {id}: inspecting event pump, markdown cache, and tool timelines.\n{}",
            "Detailed reasoning line about state transitions and buffer allocations.\n".repeat(12)
        );
        turn.record_reasoning(
            &tid,
            "",
            Some(&body),
            &format!("Step {t} summary"),
            true,
            Some((t * 30) as u64),
        );
    }
    for i in 0..tool_count {
        let tid = format!("turn-item:provider:antigravity:native-item:call_{id}_{i}");
        turn.tools.push(ToolItemState {
            id: tid.clone(),
            item_type: "command_execution".into(),
            status: "completed".into(),
            label: format!("rg -n pattern_{i} src/ bridge/src/"),
            action_kind: "search".into(),
            file_path: None,
            command: Some(format!("rg -n pattern_{i} src/ bridge/src/")),
            exit_code: Some(0),
            viewed_image_path: None,
            viewed_image_size: None,
            has_detail: true,
            detail_preview: Some("src/tui.rs:100: match ev".into()),
            expanded_input: Some(format!("rg -n pattern_{i} src/ bridge/src/")),
            expanded_output: Some("src/tui.rs:100: matched line output content\n".repeat(40)),
            expanded_diff: None,
            live_output: String::new(),
            live_running: false,
            truncated: false,
        });
        turn.record_tool_in_timeline(&tid, Some((i + 10) as u64));
    }
    let mut md = format!(
        "## Summary for {id}\n\nFixed the issue across `src/tui.rs` and `bridge/src/bridge.ts`.\n\n```rust\nfn handle_event(ev: &str) -> usize {{\n    let items = vec![1, 2, 3, 4, 5];\n    items.iter().filter(|&&x| x > 2).sum()\n}}\n```\n\n| Metric | Value |\n|---|---|\n| Latency | 12ms |\n| Bytes | 4KB |\n"
    );
    if with_media {
        md.push_str("\n![Architecture Preview](/tmp/eixo_bench_1x1.png)\n");
    }
    turn.set_assistant_final(&format!("a-{id}"), &md);
    turn.completed = true;
    turn.status = "completed".into();
    turn
}

#[test]
#[ignore]
fn perf_bench_rust_suite() {
    println!("\n=== RUST TUI PERFORMANCE BENCHMARK ===");

    // 1. record_reasoning across 250 streaming deltas (10 thoughts x 25 deltas = ~50KB)
    {
        let chunk = "Inspecting bridge streaming path and Rust allocations in detail. ".repeat(3); // ~195 B
        let t0 = Instant::now();
        let mut turn = TurnState::new("t-bench".into(), "bench".into());
        for thought_idx in 0..10 {
            let tid = format!("th-{thought_idx}");
            let mut acc = String::new();
            for d in 0..25 {
                acc.push_str(&chunk);
                let completed = d == 24;
                // Simulate current wire behavior (passing delta + full on delta)
                turn.record_reasoning(
                    &tid,
                    &chunk,
                    Some(&acc),
                    "Inspecting bridge streaming path",
                    completed,
                    Some(thought_idx as u64),
                );
            }
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        println!(
            "{:<48} {:>9.2} ms  reasoning_bytes={}",
            "1. record_reasoning (250 deltas -> 49KB)",
            ms,
            turn.all_thoughts_text().map_or(0, |s| s.len())
        );
    }

    // 2. work_segments on a 204-tool turn (200 calls)
    {
        let turn = make_heavy_turn("t-heavy", 204, false);
        let t0 = Instant::now();
        let mut seg_total = 0usize;
        for _ in 0..200 {
            seg_total += turn.work_segments().len();
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        println!(
            "{:<48} {:>9.2} ms  segments={}",
            "2. work_segments (204 tools x 200 calls)", ms, seg_total
        );
    }

    // 3. render_timeline 100 idle frames (20 turns, 1 heavy 200-tool turn, 2 media turns)
    {
        clear_turn_render_cache();
        let mut app = AppState::new("antigravity".into(), "/tmp".into(), "gemini-4-neon".into());
        for i in 0..20 {
            let tools = if i == 18 { 200 } else { 10 };
            let media = i == 17 || i == 19;
            app.turns
                .push(make_heavy_turn(&format!("t-{i}"), tools, media));
        }
        let tiny_png: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
            0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let _ = fs::write("/tmp/eixo_bench_1x1.png", tiny_png);
        let mut kitty = KittyMediaManager::new(true);
        let backend = TestBackend::new(160, 50);
        let mut terminal = Terminal::new(backend).unwrap();
        // Warm 1 frame
        let _ = terminal.draw(|f| {
            let _ = render_timeline(f, Rect::new(0, 0, 160, 44), &mut app, &mut kitty);
        });
        let t0 = Instant::now();
        for _ in 0..100 {
            let _ = terminal.draw(|f| {
                let _ = render_timeline(f, Rect::new(0, 0, 160, 44), &mut app, &mut kitty);
            });
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        let _ = fs::remove_file("/tmp/eixo_bench_1x1.png");
        println!(
            "{:<48} {:>9.2} ms  per_frame={:.2}ms",
            "3. render_timeline 100 idle frames (20 turns)",
            ms,
            ms / 100.0
        );
    }

    // 4. render_timeline 100 streaming frames (growing markdown + rust code block)
    {
        clear_turn_render_cache();
        let mut app = AppState::new("antigravity".into(), "/tmp".into(), "gemini-4-neon".into());
        for i in 0..10 {
            app.turns.push(make_heavy_turn(&format!("t-{i}"), 8, false));
        }
        let mut live = TurnState::new("t-live".into(), "Explain the architecture".into());
        live.completed = false;
        live.status = "running".into();
        app.turns.push(live);
        app.is_running = true;

        let mut kitty = KittyMediaManager::new(false);
        let backend = TestBackend::new(160, 50);
        let mut terminal = Terminal::new(backend).unwrap();
        let chunks = [
            "## Streaming Analysis\n\nHere is a breakdown:\n\n```rust\n",
            "pub fn process_frame(input: &[u8]) -> usize {\n    input.iter().filter(|&&b| b != 0).count()\n}\n",
            "```\n\n- Bullet point detailing performance metrics and cache behavior.\n",
        ];
        let t0 = Instant::now();
        for i in 0..100 {
            let c = chunks[i % chunks.len()];
            app.turns
                .last_mut()
                .unwrap()
                .append_assistant_delta("a-live", c);
            let _ = terminal.draw(|f| {
                let _ = render_timeline(f, Rect::new(0, 0, 160, 44), &mut app, &mut kitty);
            });
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        println!(
            "{:<48} {:>9.2} ms  per_frame={:.2}ms",
            "4. render_timeline 100 streaming frames",
            ms,
            ms / 100.0
        );
    }

    // 5 & 6. history save + serialized size + load_turns_windowed (60 turns, window=20)
    {
        let turns: Vec<TurnState> = (0..60)
            .map(|i| make_heavy_turn(&format!("t-{i}"), if i % 10 == 0 { 80 } else { 12 }, false))
            .collect();
        let meta = SessionIndexEntry {
            session_id: "s-bench-60".into(),
            harness: "antigravity".into(),
            model: "gemini-4-neon".into(),
            effort: Some("high".into()),
            cwd: "/tmp".into(),
            title: "Bench 60 turns".into(),
            updated_at: 1,
            turn_count: 60,
            used_tokens: Some(120_000),
            context_window: Some(1_048_576),
            ..Default::default()
        };

        let t_save = Instant::now();
        for _ in 0..5 {
            history::save_turns_preserving_hidden(&meta, &turns, 0).unwrap();
        }
        let save_ms = t_save.elapsed().as_secs_f64() * 1000.0 / 5.0;
        let jsonl_bytes = fs::metadata(default_data_dir().join("sessions/s-bench-60.jsonl"))
            .map(|m| m.len())
            .unwrap_or(0);
        println!(
            "{:<48} {:>9.2} ms  file_size={:.1} KB",
            "5. save_turns (60 turns, avg of 5)",
            save_ms,
            jsonl_bytes as f64 / 1024.0
        );

        let t_load = Instant::now();
        let mut loaded_len = 0usize;
        let mut hidden_cnt = 0usize;
        for _ in 0..10 {
            let (loaded, hidden) = history::load_turns_windowed("s-bench-60", 20).unwrap();
            loaded_len = loaded.len();
            hidden_cnt = hidden;
        }
        let load_ms = t_load.elapsed().as_secs_f64() * 1000.0 / 10.0;
        println!(
            "{:<48} {:>9.2} ms  loaded={} hidden={}",
            "6. load_turns_windowed (60->20, avg of 10)", load_ms, loaded_len, hidden_cnt
        );
    }

    // 7 & 8. the built-in plugins, and the bar with what they show
    {
        let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
        app.used_tokens = Some(84_000);
        app.context_window = Some(200_000);
        app.git_branch = Some("main".into());
        let mut host = PluginHost::default();
        *host.world() = world_of(&app);
        let built_in = || -> Vec<Source> {
            let sources = BUILT_IN.iter().map(|(name, code)| Source {
                name: name.to_string(),
                code: code.to_string(),
                ..Default::default()
            });
            sources.collect()
        };
        let t_load = Instant::now();
        for _ in 0..10 {
            host.load(built_in(), &app.settings);
        }
        let load_ms = t_load.elapsed().as_secs_f64() * 1000.0 / 10.0;
        let quota = serde_json::json!({ "quotaPill": "5h 19%" });
        let t_event = Instant::now();
        for _ in 0..1_000 {
            host.event("usage.updated", &quota);
            host.take_effects();
        }
        let event_us = t_event.elapsed().as_secs_f64() * 1000.0;
        println!(
            "{:<48} {:>9.2} ms  per_event={:.1}us",
            "7. start the built-in plugins (avg of 10)", load_ms, event_us
        );

        app.plugins = host.board().unwrap();
        let t_bar = Instant::now();
        let mut rows = 0;
        for _ in 0..1_000 {
            rows += bar_layout(&app, 120, false).lines.len();
        }
        let bar_ms = t_bar.elapsed().as_secs_f64() * 1000.0;
        println!(
            "{:<48} {:>9.2} ms  per_frame={:.1}us rows={}",
            "8. bar_layout 1000 times", bar_ms, bar_ms, rows
        );
    }

    long_session();
}

fn rss_mb() -> f64 {
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find(|l| l.starts_with("VmRSS"));
    let kb = line.and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok());
    kb.unwrap_or(0.0) / 1024.0
}

/// What a frame costs in a session of hundreds of turns, and in one turn that goes on for long.
fn long_session() {
    let draw = |width: u16| {
        let mut kitty = KittyMediaManager::new(false);
        let mut terminal = Terminal::new(TestBackend::new(width, 50)).unwrap();
        move |app_change: &mut dyn FnMut(&mut AppState), app: &mut AppState| {
            app_change(app);
            let t0 = Instant::now();
            let area = Rect::new(0, 0, width, 44);
            let _ = terminal.draw(|f| {
                render_timeline(f, area, app, &mut kitty);
            });
            t0.elapsed().as_secs_f64() * 1000.0
        }
    };
    let report = |name: &str, mut times: Vec<f64>, extra: String| {
        times.sort_by(f64::total_cmp);
        println!(
            "{name:<48} {:>9.2} ms  p95={:.2}ms {extra}",
            times[times.len() / 2],
            times[times.len() * 95 / 100],
        );
    };

    let t0 = Instant::now();
    let syntaxes = syntect::parsing::SyntaxSet::load_defaults_newlines();
    println!(
        "{:<48} {:>9.2} ms  syntaxes={}",
        "9. load the syntaxes (once, at the first code)",
        t0.elapsed().as_secs_f64() * 1000.0,
        syntaxes.syntaxes().len()
    );

    let live = |id: &str| {
        let mut turn = TurnState::new(id.into(), "Go on".into());
        turn.status = "running".into();
        turn
    };
    let code_line = |i: usize| {
        format!("    let value_{i} = compute(\"arg {i}\", {i} + 2); // step {i} of the plan\n")
    };

    clear_turn_render_cache();
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    let before = rss_mb();
    app.turns = (0..200)
        .map(|i| {
            let mut turn = make_heavy_turn(&format!("t-{i}"), 20, false);
            let code: String = (0..80).map(code_line).collect();
            turn.append_assistant_delta(&format!("a-t-{i}"), &format!("\n```rust\n{code}```\n"));
            turn
        })
        .collect();
    let state = rss_mb();
    let mut frame = draw(160);
    let first = frame(&mut |_| {}, &mut app);
    let times = (0..60).map(|_| frame(&mut |_| {}, &mut app)).collect();
    let memory = format!(
        "first={first:.0}ms state={:.0}MB drawn={:.0}MB",
        state - before,
        rss_mb() - state
    );
    report("10. idle frame, 200 turns", times, memory);
    app.turns.push(live("t-live"));
    app.is_running = true;
    let mut say = |app: &mut AppState| {
        let turn = app.turns.last_mut().unwrap();
        turn.append_assistant_delta("a", "Some more words of the answer. ");
    };
    let times = (0..100).map(|_| frame(&mut say, &mut app)).collect();
    report("11. streaming text after 200 turns", times, String::new());

    for width in [160, 60] {
        clear_turn_render_cache();
        let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
        app.turns.push(live("t-code"));
        app.is_running = true;
        let turn = app.turns.last_mut().unwrap();
        let intro: String = (0..40)
            .map(|i| format!("Paragraph {i} with `code` and **bold** text and [a link](x.rs).\n\n"))
            .collect();
        turn.append_assistant_delta("a", &format!("{intro}```rust\n"));
        turn.append_assistant_delta("a", &(0..600).map(code_line).collect::<String>());
        let mut frame = draw(width);
        let mut n = 600;
        let times = (0..60)
            .map(|i| {
                let mut say = |app: &mut AppState| {
                    let line = code_line(n);
                    let half = line.len() / 2;
                    let part = if i % 2 == 0 {
                        &line[..half]
                    } else {
                        &line[half..]
                    };
                    app.turns
                        .last_mut()
                        .unwrap()
                        .append_assistant_delta("a", part);
                    n += i % 2;
                };
                frame(&mut say, &mut app)
            })
            .collect();
        let name = format!("12. streaming a code block of 600 lines, {width}");
        report(&name, times, String::new());
    }

    clear_turn_render_cache();
    let mut app = AppState::new("/tmp".into(), "codex".into(), "codex".into());
    let mut turn = make_heavy_turn("t-work", 300, false);
    turn.completed = false;
    turn.status = "running".into();
    for i in 0..60 {
        let text = "A long thought about what to do next, and why. ".repeat(20);
        turn.record_reasoning(&format!("r{i}"), "", Some(&text), "", true, Some(400 + i));
    }
    for tool in turn.tools.iter_mut().skip(250) {
        tool.live_output = "a line of output\n".repeat(15_000);
    }
    turn.tools.last_mut().unwrap().status = "running".into();
    app.turns.push(turn);
    app.is_running = true;
    let mut frame = draw(160);
    let mut tick = |app: &mut AppState| {
        app.spinner_tick += 1;
        let tool = app.turns.last_mut().unwrap().tools.last_mut().unwrap();
        tool.live_output.push_str("one more line\n");
    };
    let times = (0..60).map(|_| frame(&mut tick, &mut app)).collect();
    report(
        "13. live turn, 300 tools, 256 KB outputs",
        times,
        String::new(),
    );
}
