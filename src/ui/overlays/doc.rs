//! The document, diff and media viewer.

use super::*;

pub(super) static DOC_CACHE: Mutex<Option<(u64, Arc<Vec<RichLine>>)>> = Mutex::new(None);

pub(super) fn render_doc_diff(
    frame: &mut Frame,
    full: Rect,
    app: &AppState,
    mut kitty: Option<&mut KittyMediaManager>,
    kitty_enabled: bool,
) -> OverlayLayout {
    let t = &app.theme;
    let max_w = (((full.width as u32) * 90 / 100) as u16).max(38);
    let max_h = (((full.height as u32) * 88 / 100) as u16).max(10);

    let is_media_preview = matches!(app.doc_mode, DocViewerMode::Media { .. })
        && !(matches!(&app.doc_mode, DocViewerMode::Media { kind, .. } if kind == "html")
            && app.doc_show_html_source);

    let has_file = app.doc_path.is_some()
        && !matches!(
            app.doc_mode,
            DocViewerMode::Directory { .. } | DocViewerMode::Url { .. }
        );
    let has_open_target =
        app.doc_path.is_some() || matches!(app.doc_mode, DocViewerMode::Url { .. });
    let is_remote = is_effective_remote_session(&app.settings.open_fallback);
    let has_open_hook = !app.settings.open_hook.trim().is_empty();
    let show_open_btn = has_open_target && (!is_remote || has_open_hook);
    let is_html_mode = matches!(&app.doc_mode, DocViewerMode::Media { kind, .. } if kind == "html");
    let media_stream_kind = match &app.doc_mode {
        DocViewerMode::Media { kind, .. } if kind == "audio" || kind == "video" => {
            Some(kind.as_str())
        }
        _ => None,
    };
    let show_scp_btn = has_file
        && matches!(
            app.doc_mode,
            DocViewerMode::Media { .. } | DocViewerMode::BinaryFile { .. }
        );

    let (w, h, badge_txt, rich_lines): (u16, u16, String, Arc<Vec<RichLine>>) = match &app.doc_mode
    {
        DocViewerMode::Media {
            kind, size_bytes, ..
        } if is_media_preview => {
            let bw = compact_modal_width(full, max_w as usize, 44, max_w);
            let bh = compact_modal_height(full, max_h.saturating_sub(2) as usize, 12, max_h);
            let kind_tag = kind.to_ascii_uppercase();
            let badge = if *size_bytes > 0 {
                format!("{kind_tag} · {}", format_bytes(*size_bytes))
            } else {
                kind_tag
            };
            (bw, bh, badge, Default::default())
        }
        DocViewerMode::Url { url, qr_lines } => {
            let qr_w = qr_lines.iter().map(|l| l.width()).max().unwrap_or(0);
            let content_w = (url.width() + 4)
                .max(qr_w + 6)
                .max(app.doc_title.width() + 12)
                .max(46);
            let bw = compact_modal_width(full, content_w, 44, max_w);
            let qr_h = if qr_lines.is_empty() {
                0
            } else {
                qr_lines.len() + 2
            };
            let bh = compact_modal_height(full, 8 + qr_h, 10, max_h);
            (bw, bh, "URL".into(), Default::default())
        }
        DocViewerMode::BinaryFile {
            path,
            mime,
            size_bytes,
        } => {
            let content_w = (path.width() + 10)
                .max(mime.width() + 14)
                .max(app.doc_title.width() + 12)
                .max(48);
            let bw = compact_modal_width(full, content_w, 44, max_w);
            let bh = compact_modal_height(full, 11, 10, max_h);
            (
                bw,
                bh,
                format!("FILE · {}", format_bytes(*size_bytes)),
                Default::default(),
            )
        }
        DocViewerMode::Directory { path, entries } => {
            let max_entry = entries
                .iter()
                .map(|(n, _)| n.width() + 6)
                .max()
                .unwrap_or(24);
            let content_w = max_entry.max(path.width() + 6).max(46);
            let bw = compact_modal_width(full, content_w, 44, max_w);
            let bh = compact_modal_height(full, entries.len().min(36) + 5, 9, max_h);
            (
                bw,
                bh,
                format!("{} items", entries.len()),
                Default::default(),
            )
        }
        _ => {
            let min_footer_w = if has_file { 44 } else { 26 };
            let raw_max_w = app
                .doc_content
                .lines()
                .map(|l| l.width())
                .max()
                .unwrap_or(0);
            let line_num_pad = if !app.doc_is_diff
                && matches!(app.doc_mode, DocViewerMode::Text | DocViewerMode::Auto)
                && app
                    .doc_path
                    .as_deref()
                    .is_some_and(|p| !p.ends_with(".md") && !p.ends_with(".markdown"))
            {
                8
            } else {
                2
            };
            let has_mermaid_fence = !app.doc_is_diff
                && matches!(app.doc_mode, DocViewerMode::Markdown | DocViewerMode::Auto)
                && app.doc_content.to_ascii_lowercase().contains("```mermaid");
            let content_w = (app.doc_title.width() + 12)
                .max(min_footer_w)
                .max(raw_max_w.saturating_add(line_num_pad + 2))
                .max(if has_mermaid_fence { max_w as usize } else { 0 });
            let bw = compact_modal_width(full, content_w, 42, max_w);
            let inner_width = bw.saturating_sub(2).max(1) as usize;

            let doc_cache_key = |mermaid_hash: Option<u64>| {
                let mut hasher = DefaultHasher::new();
                std::mem::discriminant(&app.doc_mode).hash(&mut hasher);
                app.doc_path.hash(&mut hasher);
                app.doc_is_diff.hash(&mut hasher);
                app.doc_target_line.hash(&mut hasher);
                app.doc_show_html_source.hash(&mut hasher);
                app.doc_content.hash(&mut hasher);
                inner_width.hash(&mut hasher);
                t.cache_key().hash(&mut hasher);
                if let Some(h) = mermaid_hash {
                    h.hash(&mut hasher);
                }
                hasher.finish()
            };
            let key = doc_cache_key(kitty.as_deref().map(KittyMediaManager::mermaid_state_hash));

            let built_lines = {
                let mut guard = DOC_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                match guard.as_ref().filter(|(cached, _)| *cached == key) {
                    Some((_, lines)) => Arc::clone(lines),
                    None => {
                        let built = Arc::new(build_doc_rich_lines_with_media(
                            app,
                            inner_width,
                            kitty.as_deref_mut(),
                        ));
                        // Recompute key after building so newly spawned Mermaid jobs hit the cache
                        // on the next frame instead of forcing an immediate duplicate rebuild.
                        let post_key = doc_cache_key(
                            kitty.as_deref().map(KittyMediaManager::mermaid_state_hash),
                        );
                        *guard = Some((post_key, Arc::clone(&built)));
                        built
                    }
                }
            };
            let body_rows = built_lines.len().max(1);
            let bh = compact_modal_height(full, body_rows + 3, 8, max_h);
            let badge = match built_lines.len() {
                1 => "1 line".into(),
                n => format!("{n} lines"),
            };
            (bw, bh, badge, built_lines)
        }
    };

    let area = centered_fixed_rect(full, w, h);

    let shell = render_modal_shell_with_bg(
        frame,
        area,
        ModalShellSpec {
            title: &app.doc_title,
            badge: Some((&badge_txt, t.muted)),
            border_color: t.cyan,
            header_rows: 0,
            footer_rows: 1,
            dividers: true,
        },
        t,
        t.bg,
    );

    let mut hits = Vec::new();
    let mut media: Vec<VisibleMediaSlot> = Vec::new();

    let mut scroll_pos: Option<ModalScrollPos> = None;
    app.card_max_scroll.set(0);
    let start_of = |total: usize, rows: usize| {
        let max_scroll = total.saturating_sub(rows).min(usize::from(u16::MAX));
        app.card_max_scroll.set(max_scroll as u16);
        usize::from(app.doc_scroll).min(max_scroll)
    };

    match &app.doc_mode {
        DocViewerMode::Media {
            kind,
            path,
            mime,
            size_bytes,
        } if is_media_preview => {
            let body = shell.body;
            let mut rendered_media = false;
            if kitty_enabled && body.width >= 12 && body.height >= 4 {
                if kind == "image" {
                    let max_cols = body.width.saturating_sub(4).max(8);
                    let max_rows = body.height.saturating_sub(3).max(2);
                    let dims = kitty
                        .as_deref_mut()
                        .and_then(|km| km.cached_dimensions(path))
                        .or_else(|| image::image_dimensions(path).ok())
                        .unwrap_or((800, 600));
                    let (cols, rows) = fit_modal_media_cells(dims.0, dims.1, max_cols, max_rows);
                    let img_x = body.x.saturating_add(body.width.saturating_sub(cols) / 2);
                    let img_y = body
                        .y
                        .saturating_add(body.height.saturating_sub(rows.saturating_add(2)) / 2);
                    media.push(VisibleMediaSlot {
                        screen_row: img_y,
                        screen_col: img_x,
                        cols: cols.max(1),
                        rows: rows.max(1),
                        total_cols: cols.max(1),
                        total_rows: rows.max(1),
                        crop_top_rows: 0,
                        kind: VisibleMediaKind::ImageFile { path: path.clone() },
                        allow_when_overlay: true,
                        redraw_tag: t.cache_key(),
                    });
                    let cap_y = img_y
                        .saturating_add(rows)
                        .min(body.y + body.height.saturating_sub(1));
                    let cap = format!(
                        " {} · {}×{} · {}",
                        truncate_display(&app.doc_title, body.width.saturating_sub(22) as usize),
                        dims.0,
                        dims.1,
                        format_bytes(*size_bytes)
                    );
                    frame.render_widget(
                        Paragraph::new(Line::from(Span::styled(cap, Style::default().fg(t.muted)))),
                        Rect {
                            x: body.x,
                            y: cap_y,
                            width: body.width,
                            height: 1,
                        },
                    );
                    rendered_media = true;
                } else if let Some(km) = kitty {
                    let hq_kind = match kind.as_str() {
                        "video" => "video_hq",
                        "pdf" => "pdf_hq",
                        "html" => "html_hq",
                        other => other,
                    };
                    match km.ensure_direct_media_slot(path, hq_kind) {
                        DirectMediaStatus::Ready(slot_id) => {
                            let max_cols = body.width.saturating_sub(4).max(10);
                            let max_rows = body.height.saturating_sub(3).max(3);
                            let (cols, rows) =
                                km.dynamic_modal_slot_cells(slot_id, max_cols, max_rows);
                            let img_x = body.x.saturating_add(body.width.saturating_sub(cols) / 2);
                            let img_y = body.y.saturating_add(
                                body.height.saturating_sub(rows.saturating_add(2)) / 2,
                            );
                            let pdf_page = km.current_pdf_page(slot_id);
                            let tag =
                                t.cache_key() ^ (slot_id as u64) ^ ((pdf_page.0 as u64) << 32);
                            media.push(VisibleMediaSlot {
                                screen_row: img_y,
                                screen_col: img_x,
                                cols: cols.max(1),
                                rows: rows.max(1),
                                total_cols: cols.max(1),
                                total_rows: rows.max(1),
                                crop_top_rows: 0,
                                kind: VisibleMediaKind::Syw { slot_id },
                                allow_when_overlay: true,
                                redraw_tag: tag,
                            });

                            let ctrl_y = img_y
                                .saturating_add(rows)
                                .saturating_add(1)
                                .min(body.y + body.height.saturating_sub(1));
                            let ctrl_rect = Rect {
                                x: body.x,
                                y: ctrl_y,
                                width: body.width,
                                height: 1,
                            };
                            render_doc_media_controls(
                                frame, ctrl_rect, kind, slot_id, km, t, &mut hits,
                            );
                            rendered_media = true;
                        }
                        DirectMediaStatus::Loading => {
                            render_modal_empty(
                                frame,
                                body,
                                &format!("⟳ Preparing {kind} preview…"),
                                t,
                            );
                            rendered_media = true;
                        }
                        DirectMediaStatus::Failed(reason) => {
                            let info = vec![
                                Line::from(""),
                                Line::from(vec![
                                    Span::styled("  File: ", Style::default().fg(t.muted)),
                                    Span::styled(
                                        truncate_display(&app.doc_title, body.width.saturating_sub(10) as usize),
                                        Style::default().fg(t.fg_bright).add_modifier(Modifier::BOLD),
                                    ),
                                ]),
                                Line::from(vec![
                                    Span::styled("  Type: ", Style::default().fg(t.muted)),
                                    Span::styled(
                                        format!("{mime} · {}", format_bytes(*size_bytes)),
                                        Style::default().fg(t.cyan),
                                    ),
                                ]),
                                Line::from(vec![
                                    Span::styled("  Path: ", Style::default().fg(t.muted)),
                                    Span::styled(
                                        truncate_display(path, body.width.saturating_sub(10) as usize),
                                        Style::default().fg(t.fg_soft),
                                    ),
                                ]),
                                Line::from(""),
                                Line::from(Span::styled(
                                    format!("  Preview unavailable: {reason}"),
                                    Style::default().fg(t.yellow),
                                )),
                                Line::from(Span::styled(
                                    "  Use [c Copy] or [s SCP] below to copy the path or an scp command.",
                                    Style::default().fg(t.muted),
                                )),
                            ];
                            frame.render_widget(
                                Paragraph::new(info).wrap(Wrap { trim: false }),
                                body,
                            );
                            rendered_media = true;
                        }
                    }
                }
            }
            if !rendered_media {
                let info = vec![
                    Line::from(""),
                    Line::from(vec![
                        Span::styled("  File: ", Style::default().fg(t.muted)),
                        Span::styled(
                            truncate_display(
                                &app.doc_title,
                                body.width.saturating_sub(10) as usize,
                            ),
                            Style::default()
                                .fg(t.fg_bright)
                                .add_modifier(Modifier::BOLD),
                        ),
                    ]),
                    Line::from(vec![
                        Span::styled("  Type: ", Style::default().fg(t.muted)),
                        Span::styled(
                            format!(
                                "{} ({mime}) · {}",
                                kind.to_ascii_uppercase(),
                                format_bytes(*size_bytes)
                            ),
                            Style::default().fg(t.cyan),
                        ),
                    ]),
                    Line::from(vec![
                        Span::styled("  Path: ", Style::default().fg(t.muted)),
                        Span::styled(
                            truncate_display(path, body.width.saturating_sub(10) as usize),
                            Style::default().fg(t.fg_soft),
                        ),
                    ]),
                    Line::from(""),
                    Line::from(Span::styled(
                        "  Terminal inline graphics unavailable — click [c Copy] or [s SCP] below.",
                        Style::default().fg(t.muted),
                    )),
                ];
                frame.render_widget(Paragraph::new(info).wrap(Wrap { trim: false }), body);
            }
        }
        DocViewerMode::Url { url, qr_lines } => {
            let body = shell.body;
            let mut y = body.y;
            let end_y = body.y.saturating_add(body.height);
            if y < end_y {
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(
                            " ✓ ",
                            Style::default().fg(t.green).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            if url.starts_with("http://127.0.0.1:") {
                                "Local stream — copied URL to clipboard (OSC 52)"
                            } else {
                                "Remote session — copied URL to clipboard (OSC 52)"
                            },
                            Style::default().fg(t.fg_soft),
                        ),
                    ])),
                    Rect {
                        x: body.x,
                        y,
                        width: body.width,
                        height: 1,
                    },
                );
                y = y.saturating_add(2);
            }
            let url_style = Style::default()
                .fg(t.accent)
                .add_modifier(Modifier::UNDERLINED);
            if url.width() + 2 <= body.width as usize {
                if y < end_y {
                    frame.render_widget(
                        Paragraph::new(Line::from(vec![
                            Span::raw(" "),
                            Span::styled(url.clone(), url_style),
                        ])),
                        Rect {
                            x: body.x,
                            y,
                            width: body.width,
                            height: 1,
                        },
                    );
                    y = y.saturating_add(1);
                }
            } else {
                let url_wrapped = wrap_rich_line(
                    RichLine::plain(Line::from(Span::styled(url.clone(), url_style))),
                    body.width.saturating_sub(2).max(1) as usize,
                );
                for rl in url_wrapped {
                    if y >= end_y {
                        break;
                    }
                    let padded = prefix_rich_line(vec![Span::raw(" ")], rl);
                    frame.render_widget(
                        Paragraph::new(padded.line),
                        Rect {
                            x: body.x,
                            y,
                            width: body.width,
                            height: 1,
                        },
                    );
                    y = y.saturating_add(1);
                }
            }
            y = y.saturating_add(1);
            let qr_w = qr_lines.iter().map(|l| l.width()).max().unwrap_or(0) as u16;
            let rem_h = end_y.saturating_sub(y) as usize;
            if !qr_lines.is_empty() && qr_w <= body.width && qr_lines.len() <= rem_h {
                let qr_x = body.x.saturating_add(body.width.saturating_sub(qr_w) / 2);
                for qline in qr_lines {
                    if y >= end_y {
                        break;
                    }
                    frame.render_widget(
                        Paragraph::new(Line::from(Span::styled(
                            qline.clone(),
                            Style::default().fg(Color::White).bg(Color::Black),
                        ))),
                        Rect {
                            x: qr_x,
                            y,
                            width: qr_w.min(body.width),
                            height: 1,
                        },
                    );
                    y = y.saturating_add(1);
                }
                if y < end_y {
                    let hint = "Scan QR on phone · Shift/Cmd-click URL · or click [c Copy]";
                    frame.render_widget(
                        Paragraph::new(Line::from(Span::styled(
                            format!(
                                "  {}",
                                truncate_display(hint, body.width.saturating_sub(3) as usize)
                            ),
                            Style::default().fg(t.muted),
                        ))),
                        Rect {
                            x: body.x,
                            y,
                            width: body.width,
                            height: 1,
                        },
                    );
                }
            } else if y < end_y {
                let hint = "Shift/Cmd-click URL in your terminal or click [c Copy]";
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        format!(
                            "  {}",
                            truncate_display(hint, body.width.saturating_sub(3) as usize)
                        ),
                        Style::default().fg(t.muted),
                    ))),
                    Rect {
                        x: body.x,
                        y,
                        width: body.width,
                        height: 1,
                    },
                );
            }
        }
        DocViewerMode::BinaryFile {
            path,
            mime,
            size_bytes,
        } => {
            let body = shell.body;
            let info = vec![
                Line::from(""),
                Line::from(vec![
                    Span::styled("  File: ", Style::default().fg(t.muted)),
                    Span::styled(
                        truncate_display(&app.doc_title, body.width.saturating_sub(10) as usize),
                        Style::default()
                            .fg(t.fg_bright)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("  Type: ", Style::default().fg(t.muted)),
                    Span::styled(
                        format!("{mime} · {}", format_bytes(*size_bytes)),
                        Style::default().fg(t.cyan),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("  Path: ", Style::default().fg(t.muted)),
                    Span::styled(
                        truncate_display(path, body.width.saturating_sub(10) as usize),
                        Style::default().fg(t.fg_soft),
                    ),
                ]),
                Line::from(""),
                Line::from(Span::styled(
                    "  Binary file — click [c Copy] (path) or [s SCP] below.",
                    Style::default().fg(t.muted),
                )),
            ];
            frame.render_widget(Paragraph::new(info).wrap(Wrap { trim: false }), body);
        }
        DocViewerMode::Directory { path, entries } => {
            let body = shell.body;
            if entries.is_empty() {
                render_modal_empty(frame, body, "Empty directory.", t);
            } else {
                let total = entries.len();
                let vis = body.height.max(1) as usize;
                let start = start_of(total, vis);
                let end = (start + vis).min(total);
                scroll_pos = ModalScrollPos::from_window(start, total, start, end);
                let base_dir = std::path::Path::new(path);
                for (i, (name, is_dir)) in entries[start..end].iter().enumerate() {
                    let y = body.y.saturating_add(i as u16);
                    let row_rect = Rect {
                        x: body.x,
                        y,
                        width: body.width,
                        height: 1,
                    };
                    let icon = if *is_dir { "▸ " } else { "  " };
                    let suffix = if *is_dir { "/" } else { "" };
                    let display = truncate_display(
                        &format!("{name}{suffix}"),
                        body.width.saturating_sub(5) as usize,
                    );
                    let style = if *is_dir {
                        Style::default().fg(t.accent).add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(t.fg)
                    };
                    frame.render_widget(
                        Paragraph::new(Line::from(vec![
                            Span::styled(format!(" {icon}"), Style::default().fg(t.cyan)),
                            Span::styled(display, style),
                        ])),
                        row_rect,
                    );
                    let child = base_dir.join(name).to_string_lossy().to_string();
                    push_clamped_hit(&mut hits, body, row_rect, UiHit::OverlayOpenDocLink(child));
                }
            }
        }
        _ => {
            let body = shell.body;
            let total = rich_lines.len();
            let vis = body.height.max(1) as usize;
            let start = start_of(total, vis);
            let end = (start + vis).min(total);
            if total > vis {
                scroll_pos = ModalScrollPos::from_window(start, total, start, end);
            }
            for (rel_y, rl) in rich_lines[start..end].iter().enumerate() {
                let y = body.y.saturating_add(rel_y as u16);
                let row_rect = Rect {
                    x: body.x,
                    y,
                    width: body.width,
                    height: 1,
                };
                frame.render_widget(Paragraph::new(rl.line.clone()), row_rect);
                for lk in &rl.links {
                    let lx = body.x.saturating_add(lk.col_start);
                    let lw = lk.col_end.saturating_sub(lk.col_start);
                    if lw > 0 {
                        push_clamped_hit(
                            &mut hits,
                            body,
                            Rect {
                                x: lx,
                                y,
                                width: lw,
                                height: 1,
                            },
                            UiHit::OverlayOpenDocLink(lk.target.clone()),
                        );
                    }
                }
            }
        }
    }

    // Footer: every action chip is clickable and responsively adapts to narrow terminals.
    if let Some(foot) = shell.footer {
        let wide_needed: u16 = 1
            + "[c Copy] ".len() as u16
            + if show_open_btn {
                "[o Open] ".len() as u16
            } else {
                0
            }
            + if media_stream_kind.is_some() {
                "[w Listen] ".len() as u16
            } else {
                0
            }
            + if show_scp_btn {
                "[s SCP] ".len() as u16
            } else {
                0
            }
            + if is_html_mode {
                "[v Preview] ".len() as u16
            } else {
                0
            }
            + "[Esc Close]".len() as u16
            + if scroll_pos.is_some() { 14 } else { 1 };
        let narrow = foot.width < wide_needed;
        let mut left_spans: Vec<Span<'static>> = vec![Span::raw(" ")];
        let mut col = foot.x.saturating_add(1);
        let mut push_btn = |lbl: &str, fg: Color, hit: UiHit| {
            let bw = lbl.width() as u16;
            if col.saturating_add(bw) <= foot.x.saturating_add(foot.width) {
                push_clamped_hit(
                    &mut hits,
                    foot,
                    Rect {
                        x: col,
                        y: foot.y,
                        width: bw,
                        height: 1,
                    },
                    hit,
                );
                left_spans.push(Span::styled(
                    lbl.to_string(),
                    Style::default().fg(fg).add_modifier(Modifier::UNDERLINED),
                ));
                col = col.saturating_add(bw);
                left_spans.push(Span::raw(" "));
                col = col.saturating_add(1);
            }
        };

        push_btn(
            if narrow { "[c]" } else { "[c Copy]" },
            t.cyan,
            UiHit::OverlayCopyDoc,
        );
        if show_open_btn {
            let lbl = if narrow {
                "[o]"
            } else if !is_remote {
                "[o Open]"
            } else {
                "[o Hook]"
            };
            push_btn(lbl, t.accent, UiHit::OverlayOpenDocExternal);
        }
        if let Some(mk) = media_stream_kind {
            let lbl = if narrow {
                "[w]"
            } else if mk == "video" {
                "[w Watch]"
            } else {
                "[w Listen]"
            };
            push_btn(lbl, t.green, UiHit::OverlayShareMedia);
        }
        if show_scp_btn && !narrow {
            push_btn("[s SCP]", t.yellow, UiHit::OverlayCopyDocScp);
        }
        if is_html_mode {
            let lbl = if app.doc_show_html_source {
                if narrow {
                    "[v]"
                } else {
                    "[v Preview]"
                }
            } else if narrow {
                "[v]"
            } else {
                "[v Source]"
            };
            push_btn(lbl, t.magenta, UiHit::OverlayToggleHtmlSource);
        }
        push_btn(
            if narrow { "[Esc]" } else { "[Esc Close]" },
            t.muted,
            UiHit::OverlayClose,
        );

        // Make scroll arrows clickable when a scroll indicator is present.
        if let Some(sp) = scroll_pos {
            let right_end = foot.x.saturating_add(foot.width);
            if right_end >= foot.x.saturating_add(12) {
                if sp.has_down {
                    push_clamped_hit(
                        &mut hits,
                        foot,
                        Rect {
                            x: right_end.saturating_sub(3),
                            y: foot.y,
                            width: 3,
                            height: 1,
                        },
                        UiHit::OverlayDocScroll(10),
                    );
                }
                if sp.has_up {
                    let count_str = format!(" {} / {} ", sp.selected_1b, sp.total);
                    let up_off =
                        (count_str.width() as u16).saturating_add(if sp.has_down { 5 } else { 3 });
                    if right_end >= foot.x.saturating_add(up_off) {
                        push_clamped_hit(
                            &mut hits,
                            foot,
                            Rect {
                                x: right_end.saturating_sub(up_off),
                                y: foot.y,
                                width: 3,
                                height: 1,
                            },
                            UiHit::OverlayDocScroll(-10),
                        );
                    }
                }
            }
        }

        render_modal_footer_spans(frame, foot, left_spans, scroll_pos, t);
    }

    OverlayLayout {
        modal: shell.modal,
        hits,
        media,
    }
}

pub(super) fn render_doc_media_controls(
    frame: &mut Frame,
    rect: Rect,
    kind: &str,
    slot_id: u32,
    kitty: &mut KittyMediaManager,
    t: &crate::ui::theme::Theme,
    hits: &mut Vec<HitRegion>,
) {
    if rect.width == 0 || rect.height == 0 {
        return;
    }
    let compact = rect.width < 52;
    let mut spans: Vec<Span<'static>> = vec![Span::raw("  ")];
    let mut col = rect.x.saturating_add(2);
    let push_ctrl = |spans: &mut Vec<Span<'static>>,
                     col: &mut u16,
                     hits: &mut Vec<HitRegion>,
                     lbl: &str,
                     style: Style,
                     action: MediaControlAction| {
        let w = lbl.width() as u16;
        push_clamped_hit(
            hits,
            rect,
            Rect {
                x: *col,
                y: rect.y,
                width: w,
                height: 1,
            },
            UiHit::OverlayDocMediaControl { slot_id, action },
        );
        spans.push(Span::styled(lbl.to_string(), style));
        *col = col.saturating_add(w);
    };

    if kind == "pdf" {
        let (cur_idx, total) = kitty.current_pdf_page(slot_id);
        let page_num = cur_idx + 1;
        let total_disp = total.max(1);
        let prev_lbl = if compact { "[◀]" } else { "[ ◀ Prev ]" };
        let next_lbl = if compact { "[▶]" } else { "[ Next ▶ ]" };
        let mid = if compact {
            format!(" {page_num}/{total_disp} ")
        } else {
            format!("  Page {page_num} / {total_disp}  ")
        };
        push_ctrl(
            &mut spans,
            &mut col,
            hits,
            prev_lbl,
            Style::default().fg(if cur_idx > 0 { t.accent } else { t.muted }),
            MediaControlAction::PdfPrev,
        );
        spans.push(Span::styled(
            mid.clone(),
            Style::default().fg(t.fg_soft).add_modifier(Modifier::BOLD),
        ));
        col = col.saturating_add(mid.width() as u16);
        push_ctrl(
            &mut spans,
            &mut col,
            hits,
            next_lbl,
            Style::default().fg(if cur_idx + 1 < total_disp {
                t.accent
            } else {
                t.muted
            }),
            MediaControlAction::PdfNext,
        );
    } else if kind == "video" || kind == "audio" {
        let is_video = kind == "video";
        let (playing, cur, muted, repeat) = if is_video {
            let vs = kitty.videos.get(&slot_id);
            (
                vs.is_some_and(|v| v.playing),
                vs.map(|v| v.current_secs()).unwrap_or(0.0),
                vs.map(|v| v.muted).unwrap_or(true),
                vs.is_some_and(|v| v.repeat),
            )
        } else {
            let au = kitty.audios.get(&slot_id);
            (
                au.is_some_and(|a| a.playing),
                au.map(|a| a.current_secs()).unwrap_or(0.0),
                false,
                au.is_some_and(|a| a.repeat),
            )
        };
        let dur = kitty
            .cached_syw(slot_id)
            .and_then(|m| m.duration)
            .unwrap_or(0.0);
        let play_lbl = if playing {
            if compact {
                "[⏸]"
            } else {
                "[ ⏸ Pause ]"
            }
        } else if compact {
            "[▶]"
        } else {
            "[ ▶ Play ]"
        };
        push_ctrl(
            &mut spans,
            &mut col,
            hits,
            play_lbl,
            Style::default().fg(t.green),
            MediaControlAction::TogglePlay,
        );
        let ts = format!(" {cur:.1}/{dur:.1}s ");
        spans.push(Span::styled(ts.clone(), Style::default().fg(t.fg_soft)));
        col = col.saturating_add(ts.width() as u16);
        push_ctrl(
            &mut spans,
            &mut col,
            hits,
            if compact { "[-1]" } else { "[-1s]" },
            Style::default().fg(t.accent),
            MediaControlAction::SeekBack,
        );
        spans.push(Span::raw(" "));
        col = col.saturating_add(1);
        push_ctrl(
            &mut spans,
            &mut col,
            hits,
            if compact { "[+1]" } else { "[+1s]" },
            Style::default().fg(t.accent),
            MediaControlAction::SeekFwd,
        );
        if is_video {
            spans.push(Span::raw(" "));
            col = col.saturating_add(1);
            push_ctrl(
                &mut spans,
                &mut col,
                hits,
                if muted { "[🔇]" } else { "[🔊]" },
                Style::default().fg(if muted { t.yellow } else { t.green }),
                MediaControlAction::ToggleMute,
            );
        }
        spans.push(Span::raw(" "));
        col = col.saturating_add(1);
        push_ctrl(
            &mut spans,
            &mut col,
            hits,
            if repeat { "[↻ On]" } else { "[↻]" },
            Style::default().fg(if repeat { t.accent } else { t.muted }),
            MediaControlAction::ToggleRepeat,
        );
        if is_video && !compact {
            if let Some(meta) = kitty.cached_syw(slot_id) {
                let mut info = String::new();
                if let (Some(vw), Some(vh)) = (meta.orig_width, meta.orig_height) {
                    if vw > 0 && vh > 0 {
                        info.push_str(&format!("  {vw}×{vh}"));
                    }
                }
                if let Some(fps) = meta.fps {
                    if fps > 0.0 {
                        info.push_str(&format!(" · {:.0}fps", fps.round()));
                    }
                }
                if !info.is_empty() {
                    spans.push(Span::styled(info, Style::default().fg(t.muted)));
                }
            }
        }
    } else if kind == "html" {
        spans.push(Span::styled(
            "HTML preview · click [v Source] to view code",
            Style::default().fg(t.muted),
        ));
    }

    frame.render_widget(Paragraph::new(Line::from(spans)), rect);
}

#[cfg(test)]
pub(super) fn build_doc_rich_lines(app: &AppState, max_width: usize) -> Vec<RichLine> {
    build_doc_rich_lines_with_media(app, max_width, None)
}

pub(super) fn build_doc_rich_lines_with_media(
    app: &AppState,
    max_width: usize,
    mut kitty: Option<&mut KittyMediaManager>,
) -> Vec<RichLine> {
    let t = &app.theme;
    let is_diff = app.doc_is_diff || matches!(app.doc_mode, DocViewerMode::Diff);
    let is_md = !is_diff
        && (matches!(app.doc_mode, DocViewerMode::Markdown)
            || (matches!(app.doc_mode, DocViewerMode::Auto)
                && (app.doc_path.as_deref().is_some_and(|p| {
                    let lower = p.to_ascii_lowercase();
                    lower.ends_with(".md") || lower.ends_with(".markdown")
                }) || app.doc_path.is_none())));

    let mut out: Vec<RichLine> = Vec::new();
    let wrap_w = max_width.max(1);

    if is_diff {
        for raw in app.doc_content.lines() {
            let line = render_diff_line_with_theme(raw, t);
            out.extend(wrap_rich_line(RichLine::plain(line), wrap_w));
        }
    } else if is_md {
        let md_w = wrap_w.saturating_sub(2).max(1);
        for rl in render_markdown_for_timeline_rich(&app.doc_content, Some(md_w), t) {
            let plain: String = rl.line.spans.iter().map(|s| s.content.as_ref()).collect();
            if let Some(mermaid_src) = parse_mermaid_marker(&plain) {
                let status = kitty
                    .as_deref_mut()
                    .map(|km| km.render_mermaid_lines(&mermaid_src))
                    .unwrap_or(MermaidRenderStatus::Unsupported);
                match status {
                    MermaidRenderStatus::Ready(diagram) => {
                        out.extend(wrap_rich_line(
                            RichLine::plain(Line::from(Span::styled(
                                "  ┌─ mermaid ",
                                Style::default().fg(t.muted),
                            ))),
                            wrap_w,
                        ));
                        for styled_row in style_mermaid_lines(&diagram, t) {
                            let mut row_spans = Vec::with_capacity(styled_row.len() + 1);
                            row_spans.push(Span::styled("  │ ", Style::default().fg(t.border)));
                            row_spans.extend(styled_row);
                            out.extend(wrap_rich_line(
                                RichLine::plain(Line::from(row_spans)),
                                wrap_w,
                            ));
                        }
                        out.extend(wrap_rich_line(
                            RichLine::plain(Line::from(Span::styled(
                                "  └─",
                                Style::default().fg(t.muted),
                            ))),
                            wrap_w,
                        ));
                    }
                    MermaidRenderStatus::Loading | MermaidRenderStatus::Unsupported => {
                        let hdr = if matches!(status, MermaidRenderStatus::Loading) {
                            "  ┌─ mermaid (rendering…) "
                        } else {
                            "  ┌─ mermaid "
                        };
                        out.extend(wrap_rich_line(
                            RichLine::plain(Line::from(Span::styled(
                                hdr,
                                Style::default().fg(t.muted),
                            ))),
                            wrap_w,
                        ));
                        for cl in highlight_code_lines_with_theme(&mermaid_src, "mermaid", t) {
                            let mut spans = vec![Span::raw("  ")];
                            spans.extend(cl.spans);
                            out.extend(wrap_rich_line(RichLine::plain(Line::from(spans)), wrap_w));
                        }
                        out.extend(wrap_rich_line(
                            RichLine::plain(Line::from(Span::styled(
                                "  └─",
                                Style::default().fg(t.muted),
                            ))),
                            wrap_w,
                        ));
                    }
                }
                continue;
            }
            let padded = prefix_rich_line(vec![Span::raw(" ")], rl);
            out.extend(wrap_rich_line(padded, wrap_w));
        }
    } else {
        let ext = app
            .doc_path
            .as_deref()
            .and_then(|p| p.rsplit('.').next())
            .unwrap_or("txt");
        let highlighted = highlight_code_lines_with_theme(&app.doc_content, ext, t);
        let num_w = highlighted.len().max(1).to_string().len().max(2);
        let show_nums = wrap_w >= num_w + 10;
        for (idx, line) in highlighted.into_iter().enumerate() {
            let line_no = idx + 1;
            let is_target = app.doc_target_line == Some(line_no);
            let mut spans = Vec::new();
            if show_nums {
                let gutter_style = if is_target {
                    Style::default().fg(t.accent).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(t.muted)
                };
                let bar = if is_target { "┃" } else { "│" };
                spans.push(Span::styled(
                    format!(" {line_no:>num_w$} {bar} "),
                    gutter_style,
                ));
            } else {
                spans.push(Span::raw(" "));
            }
            if is_target && !t.is_ansi {
                for mut sp in line.spans {
                    sp.style = sp.style.bg(t.surface_alt);
                    spans.push(sp);
                }
            } else {
                spans.extend(line.spans);
            }
            out.extend(wrap_rich_line(RichLine::plain(Line::from(spans)), wrap_w));
        }
    }
    if out.is_empty() {
        out.push(RichLine::plain(Line::from("")));
    }
    out
}
