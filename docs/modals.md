# Modals

All overlays share one look and are built from `src/ui/modal.rs`. The cards of plugins, `/usage` among them, are drawn by
`src/ui/overlays/plugin.rs`.

## Look

| Part | Rule |
| --- | --- |
| Frame | Rounded, on `t.surface`. The border says what it is about: `t.accent` for navigation, `t.cyan` for information, `t.magenta` for models and skills, `t.yellow` while recording a shortcut, `t.red` to confirm something destructive |
| Title | Bold at the left. A count or a shortcut goes into the badge at the right, not into the title |
| Search | `⌕`, then a placeholder in italics, or the text and a `▏` cursor |
| Dividers | `─` in `t.border` around the body. They go away when the terminal is too low |
| Selected row | A rail `┃ ` and `t.surface_alt` over the whole width. Never a block of the accent color: icons are transparent, and colors in the row have a meaning |
| Active row | A thin green rail `│ `, or `● active` at the right |
| Footer | Keys at the left, clickable ones as `[r refresh]`. In lists the position at the right: `▲ 4 / 23 ▼` |

Do not repeat in each row what is the same for all, such as the folder in `/resume`.

## Building blocks

- **Size:** `compact_modal_width`, `compact_modal_height`, `centered_fixed_rect`. The height includes header, dividers and
  footer.
- **Shell:** `render_modal_shell` with a `ModalShellSpec` clears the area, draws frame, title, badge and dividers, and
  returns the rects of `header`, `body` and `footer`.
- **Search, divider, empty list:** `render_modal_search`, `render_modal_divider`, `render_modal_empty`.
- **Rows:** `modal_row_chrome(selected, active, accent, t)` gives rail and background, `render_padded_row` fills the
  width.
- **Footer:** `render_modal_footer_hint`, or `render_modal_footer_spans` for clickable parts.
- **Clicks:** `push_list_row_hits` or `push_clamped_hit`, which keep the area inside the modal.

**The picker** has three tabs, Harness, Model and Team, in one modal: `Overlay::Picker(PickerTab)`. A tab calls
`render_picker_shell` (`overlays/picker.rs`) and draws only its rows and footer, so nothing moves when you switch.
Choices are kept in `AppState::picker`, and `close_picker` sends them in one request. Draw from `picker_driver`,
`picker_catalog` and `picker_model`, not from the session, so that every tab shows the harness that was chosen.

## Icons of harnesses

Always use `render_harness_icon_span`, with the slot width of `harness_icon_slot_width(kitty_enabled)`.

- **With Kitty graphics** it leaves blank cells and adds a `VisibleMediaSlot` to `OverlayLayout.media`.
  `HarnessIconMode::Inline1Row` is for rows of one line. `Centered2Row` is for cards of two: the PNG is padded into a
  canvas of 1:2, so it is centered in every terminal without offsets in pixels.
- **Without,** it draws the glyph of the harness (`✳`, `◈`, …) in its color, and nothing for Kitty is sent.
- `allow_when_overlay` is set, and `redraw_tag` holds theme and selection, so that icons are placed again when the cells
  under them change.

A modal with icons gets `kitty_enabled` from `render_overlay_with_kitty` and returns the slots in its `OverlayLayout`.

## A new modal

1. Add the variant to `Overlay` (`src/state/app.rs`), its keys to `src/tui/overlay_keys.rs` and its clicks to
   `src/tui/mouse.rs`.
2. Draw it in a file of its own in `src/ui/overlays/`: size, shell, rows, footer. Return
   `OverlayLayout { modal, hits, media }`.
3. It has to work at 40 columns and 24 rows. Cut text with `truncate_display` and leave out what is not needed.
4. Test it in `src/ui/overlays/tests.rs` at `160×50` and `40×24`: every hit lies inside the modal. With icons, test it
   with and without Kitty.
