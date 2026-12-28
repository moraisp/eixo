//! The standing instructions of eixo, as the bridge lists them.

use super::*;

/// One rule of `rules.list`.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Rule {
    pub id: String,
    pub description: Option<String>,
    pub built_in: bool,
    pub enabled: bool,
    pub harnesses: Option<Vec<String>>,
    pub bytes: u64,
    pub path: Option<String>,
    pub text: String,
    pub state: String,
    pub reason: Option<String>,
    pub pending: bool,
}

impl Rule {
    /// The reason of the bridge, which is a sentence, as a part of a line.
    fn short_reason(&self) -> Option<String> {
        let reason = one_line(self.reason.as_deref()?);
        Some(reason.trim_end_matches('.').to_string())
    }

    pub fn is_gone(&self) -> bool {
        self.path.is_none() && !self.built_in
    }

    fn harness_names(&self) -> Option<String> {
        let names = self.harnesses.as_ref()?;
        let names: Vec<&str> = names.iter().map(|name| harness_short_label(name)).collect();
        Some(one_line(&names.join(", ")))
    }

    /// What there is to say about it, the most important first.
    fn remarks(&self, t: &Theme) -> Vec<(String, Color)> {
        let reason = self.short_reason();
        let mut remarks = Vec::new();
        if self.is_gone() {
            remarks.push(("file is gone".into(), t.yellow));
        } else {
            match self.state.as_str() {
                "off" => remarks.push(("off".into(), t.muted)),
                "other_harness" => remarks.push(("other harness".into(), t.muted)),
                "other_session" => remarks.push(("other session".into(), t.muted)),
                "over_budget" => remarks.push(("over budget".into(), t.yellow)),
                "unavailable" => {
                    remarks.push((reason.unwrap_or_else(|| "not available".into()), t.muted));
                }
                "error" => {
                    let reason = reason.map(|reason| format!("error: {reason}"));
                    remarks.push((reason.unwrap_or_else(|| "error".into()), t.red));
                }
                _ => {}
            }
        }
        if self.pending {
            remarks.push(("from /new".into(), t.cyan));
        }
        if self.built_in {
            remarks.push(("built-in".into(), t.muted));
        }
        remarks
    }
}

fn listed_rules(app: &AppState) -> Vec<Rule> {
    let rules = app.overlay_data.get("rules").and_then(|v| v.as_array());
    let rules = rules.into_iter().flatten();
    rules
        .filter_map(|rule| serde::Deserialize::deserialize(rule).ok())
        .collect()
}

pub fn filtered_rules(app: &AppState) -> Vec<Rule> {
    let q = app.overlay_query.trim().to_lowercase();
    let mut rules = listed_rules(app);
    rules.retain(|rule| {
        let texts = [
            Some(rule.id.clone()),
            rule.description.clone(),
            rule.harness_names(),
        ];
        let mut texts = texts.into_iter().flatten();
        texts.any(|text| text.to_lowercase().contains(&q))
    });
    rules
}

/// The limit is set in thousands, so these are not 1,024 bytes.
fn kilobytes(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / 1000.0)
}

fn rule_size(bytes: u64) -> String {
    if bytes < 1000 {
        format!("{bytes} B")
    } else {
        format!("{} KB", kilobytes(bytes))
    }
}

fn channel_words(channel: &str) -> &'static str {
    match channel {
        "system_prompt" => "system prompt",
        "developer_context" => "developer context",
        "session_instructions" => "session instructions",
        _ => "with the prompt",
    }
}

pub(super) fn render_rules(frame: &mut Frame, full: Rect, app: &AppState) -> OverlayLayout {
    let t = &app.theme;
    let data = &app.overlay_data;
    let text_of = |key: &str| data.get(key).and_then(|v| v.as_str());
    let all = listed_rules(app);
    let rules = filtered_rules(app);

    let size = |key: &str| data.get(key).and_then(|v| v.as_u64());
    let badge = match size("usedBytes").zip(size("maxBytes")) {
        Some((used, max)) => format!("{} / {} KB", kilobytes(used), kilobytes(max)),
        None => "/rules".to_string(),
    };
    let driver = text_of("driver").unwrap_or(&app.driver);
    let mut about = one_line(harness_short_label(driver));
    if let Some(channel) = text_of("channel") {
        about = format!("{about} · {}", channel_words(channel));
    }

    let is_narrow = full.width < 60;
    // Claude keeps the system prompt of a resumed conversation until it is compacted.
    let note = if data.get("awaitsCompaction") != Some(&true.into()) {
        ""
    } else if is_narrow {
        about.clear();
        "Resumed: changes from /compact"
    } else {
        about.push_str(" · ");
        "resumed: rules changed since it began count only after /compact"
    };
    let hint = if app.rules_filter_mode {
        " Type to filter · Enter done · Esc"
    } else if is_narrow {
        " Space · Enter · y path · / · Esc"
    } else {
        " Space on/off · Enter open · y copy path · / filter · Esc"
    };
    let names: Vec<String> = rules.iter().map(|rule| one_line(&rule.id)).collect();
    let name_w = names.iter().map(|name| name.width()).max().unwrap_or(0);
    let name_w = name_w.clamp(8, if is_narrow { 16 } else { 28 });
    // What stands after the name. The size has a column of its own if there is room for one.
    let tails: Vec<Vec<(String, Color)>> = rules
        .iter()
        .map(|rule| {
            let mut tail = rule.remarks(t);
            let harnesses = rule.harness_names().map(|names| (names, t.fg_soft));
            if is_narrow {
                tail.extend(harnesses);
                tail.push((rule_size(rule.bytes), t.muted));
            } else if let Some(harnesses) = harnesses {
                tail.insert(0, harnesses);
            }
            tail
        })
        .collect();
    let size_w = if is_narrow { 0 } else { 9 };
    let tail_w = |tail: &Vec<(String, Color)>| {
        let texts = tail.iter().map(|(text, _)| text.width() + 3);
        texts.sum::<usize>()
    };
    let row_w = 5 + name_w + size_w + tails.iter().map(tail_w).max().unwrap_or(0);
    let header_w = 3 + about.width() + note.width();
    let content_w = row_w.max(hint.width() + 10).max(header_w);
    let max_w = (((full.width as u32) * 76 / 100) as u16).clamp(48, 96);
    let w = compact_modal_width(full, content_w, 38, max_w);

    let empty = if data.is_null() {
        Some("Loading rules…")
    } else if all.is_empty() {
        Some("No rules.")
    } else if rules.is_empty() {
        Some("No matching rules.")
    } else {
        None
    };
    let mut help = Vec::new();
    if let Some(dir) = text_of("rulesDir").filter(|_| all.iter().all(|rule| rule.built_in)) {
        let dir = home_as_tilde(&one_line(dir));
        let text = format!("Add your own: one .md file for each rule in {dir}");
        let text = Span::styled(text, Style::default().fg(t.fg_soft));
        help = wrap_styled_spans(vec![text], usize::from(w.saturating_sub(6)));
    }
    let help_rows = if help.is_empty() { 0 } else { help.len() + 1 };
    let max_h = (((full.height as u32) * 74 / 100) as u16).max(9);
    let h = compact_modal_height(full, 6 + rules.len().max(1) + help_rows, 9, max_h);
    let shell = render_modal_shell(
        frame,
        centered_fixed_rect(full, w, h),
        ModalShellSpec {
            title: "Rules",
            badge: Some((&badge, t.muted)),
            border_color: t.cyan,
            header_rows: 2,
            footer_rows: 2,
            dividers: true,
        },
        t,
    );

    let mut hits = Vec::new();
    if let Some(header) = shell.header {
        let room = usize::from(header.width).saturating_sub(3);
        let about = truncate_display(&about, room);
        let note = truncate_display(note, room - about.width());
        let about = Line::from(vec![
            Span::styled(format!("  {about}"), Style::default().fg(t.fg_soft)),
            Span::styled(note, Style::default().fg(t.yellow)),
        ]);
        frame.render_widget(
            Paragraph::new(about),
            Rect {
                height: 1,
                ..header
            },
        );
        let search = Rect {
            y: header.y.saturating_add(1),
            height: header.height.saturating_sub(1),
            ..header
        };
        let placeholder = if app.rules_filter_mode {
            "Type to filter…"
        } else {
            "/ to filter rules"
        };
        render_modal_search(frame, search, &app.overlay_query, placeholder, t);
        if !app.rules_filter_mode {
            let key = UiHit::OverlayKey(KeyCode::Char('/'), KeyModifiers::NONE);
            push_clamped_hit(&mut hits, header, search, key);
        }
    }

    let mut list = shell.body;
    let help_rows = (help_rows as u16).min(list.height.saturating_sub(1));
    list.height -= help_rows;
    // One blank row before the help.
    for (offset, line) in (1..help_rows).zip(help) {
        let row = Rect {
            x: list.x.saturating_add(2),
            y: list.bottom().saturating_add(offset),
            width: list.width.saturating_sub(2),
            height: 1,
        };
        frame.render_widget(Paragraph::new(Line::from(line)), row);
    }

    let selected = app.overlay_selected.min(rules.len().saturating_sub(1));
    let (start, end) = window_slice(rules.len(), selected, list.height as usize);
    if let Some(message) = empty {
        render_modal_empty(frame, list, message, t);
    }
    push_list_row_hits(&mut hits, list, start, end);
    for i in start..end {
        let rule = &rules[i];
        let row = Rect {
            y: list.y.saturating_add((i - start) as u16),
            height: 1,
            ..list
        };
        let chrome = modal_row_chrome(i == selected, rule.enabled, t.cyan, t);
        let on_row = |color| Style::default().fg(color).bg(chrome.bg);
        push_clamped_hit(
            &mut hits,
            list,
            Rect { width: 5, ..row },
            UiHit::OverlayToggleRule(i),
        );
        let mark = checkbox(rule.enabled);
        let mark_color = if rule.enabled { t.green } else { t.muted };
        let name = truncate_display(&names[i], name_w);
        let name = format!("{name}{}", " ".repeat(name_w.saturating_sub(name.width())));
        let name_style = if i == selected {
            on_row(t.fg_bright).add_modifier(Modifier::BOLD)
        } else if rule.enabled {
            on_row(t.fg_bright)
        } else {
            on_row(t.fg_soft)
        };
        let mut spans = vec![
            chrome.rail,
            Span::styled(mark, on_row(mark_color).add_modifier(Modifier::BOLD)),
            Span::styled(name, name_style),
        ];
        if size_w > 0 {
            let size = format!("{:>size_w$}", rule_size(rule.bytes));
            spans.push(Span::styled(size, on_row(t.muted)));
        }
        let mut room = usize::from(row.width).saturating_sub(6 + name_w + size_w);
        for (n, (text, color)) in tails[i].iter().enumerate() {
            let gap = if n == 0 { "  " } else { " · " };
            if room < gap.width() + 4 {
                break;
            }
            let text = truncate_display(text, room - gap.width());
            room -= gap.width() + text.width();
            spans.push(Span::styled(gap, on_row(t.muted)));
            spans.push(Span::styled(text, on_row(*color)));
        }
        let spans = highlight_modal_spans(spans, 2, &app.overlay_query, t);
        render_padded_row(frame, row, spans, chrome.bg);
    }

    if let Some(footer) = shell.footer {
        let detail = rules.get(selected).and_then(|rule| {
            let description = rule.description.as_deref().map(one_line);
            rule.short_reason().or(description)
        });
        if let Some(detail) = detail {
            let room = usize::from(footer.width).saturating_sub(2);
            let detail = format!(" {}", truncate_display(&detail, room));
            let detail = Span::styled(detail, Style::default().fg(t.fg_soft));
            frame.render_widget(
                Paragraph::new(detail),
                Rect {
                    height: 1,
                    ..footer
                },
            );
        }
        render_modal_footer_hint(
            frame,
            Rect {
                y: footer.y.saturating_add(1),
                height: footer.height.saturating_sub(1),
                ..footer
            },
            hint,
            ModalScrollPos::from_window(selected, rules.len(), start, end),
            t,
        );
    }
    OverlayLayout {
        modal: shell.modal,
        hits,
        media: Vec::new(),
    }
}
