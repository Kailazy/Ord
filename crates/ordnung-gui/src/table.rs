//! Split out of `main.rs`; part of the GUI `App`.
use crate::ui::phosphor_icons::{app as icons, named};
use super::*;

/// The header row's height.
const HEADER_H: f32 = 22.0;

/// Move `col` to sit just before `before`, or to the end for `None`. Says
/// whether the order changed.
fn move_column(order: &mut Vec<TableColumn>, col: TableColumn, before: Option<TableColumn>) -> bool {
    let was = order.clone();
    if before != Some(col) {
        order.retain(|&c| c != col);
        let at = before
            .and_then(|b| order.iter().position(|&c| c == b))
            .unwrap_or(order.len());
        order.insert(at, col);
    }
    *order != was
}

impl App {
    /// Re-read the selected track's full Tags from the catalog. Call after any
    /// change that may have touched its row (rename / convert / rescan).
    pub(crate) fn refresh_selected(&mut self) {
        let (track, has_art) = match self.selected {
            // A device row isn't in the catalog — synthesize the inspector's
            // Track straight from the scan, so the same right-hand panel
            // (details, tag edit, embedded cover via the file itself) serves
            // a stick exactly like the library. No analysis: the file was
            // never analyzed by Ordnung.
            Some(id) if id >= USB_ID_BASE => (
                usb_track_index(id)
                    .and_then(|i| self.usb_tracks.get(i))
                    .map(|t| ordnung_core::model::Track {
                        id,
                        source_path: t.source_path.clone(),
                        format: t.format,
                        properties: Some(t.properties.clone()),
                        tags: t.tags.clone(),
                        analysis: None,
                        cues: Vec::new(),
                    }),
                false,
            ),
            Some(id) => match Catalog::open(&self.db_path) {
                Ok(c) => (
                    c.get_track(id).ok(),
                    c.has_external_artwork_full(id).unwrap_or(false),
                ),
                Err(_) => (None, false),
            },
            None => (None, false),
        };
        // Every finished job (cover fetch, analysis, vinyl sync) lands here
        // through `update`, so unsaved edits in the inspector's form must
        // survive the re-read: keep the buffers when the same track is still
        // selected and the form is dirty. A new selection or a clean form
        // reloads them so they never show a previous track's values.
        let same_track = self.selected_track.as_ref().map(|t| t.id) == track.as_ref().map(|t| t.id);
        let keep_edits = same_track && track.is_some() && self.tag_edit != self.tag_edit_saved;
        self.selected_track = track;
        if !keep_edits {
            self.tag_edit = self
                .selected_track
                .as_ref()
                .map(|t| TagEdit::from_tags(&t.tags))
                .unwrap_or_default();
            self.tag_edit_saved = self.tag_edit.clone();
        }
        self.selected_has_external_art = has_art;
    }

    /// Set the primary (inspector) row, reloading the inspector only when it
    /// actually changes. `None` clears the inspector.
    pub(crate) fn set_primary(&mut self, id: Option<Id>) {
        if self.selected != id {
            self.selected = id;
            // A new track starts in read-only mode: edit mode is a deliberate
            // per-track action, and leaving it latched would show the next
            // track's tags as an open form. Reset here rather than in
            // `refresh_selected`, which also runs after a save — where staying
            // in the form is the right behaviour.
            self.tags_editing = false;
            self.refresh_selected();
        }
    }

    /// Resolve a modifier-aware click into the selection set. Plain click selects
    /// just `id`; Cmd toggles it; Shift extends a contiguous range (in visible row
    /// order) from the anchor. Keeps `selected` (the inspector's primary) pointing
    /// at a selected row.
    pub(crate) fn apply_click_selection(&mut self, id: Id, mods: egui::Modifiers) {
        if mods.command || mods.mac_cmd {
            if !self.selection.remove(&id) {
                self.selection.insert(id);
            }
            self.select_anchor = Some(id);
        } else if mods.shift {
            let anchor = self.select_anchor.or(self.selected);
            let range = anchor.and_then(|a| {
                let ai = self.rows.iter().position(|r| r.id == a)?;
                let bi = self.rows.iter().position(|r| r.id == id)?;
                let (lo, hi) = if ai <= bi { (ai, bi) } else { (bi, ai) };
                Some(
                    self.rows[lo..=hi]
                        .iter()
                        .map(|r| r.id)
                        .collect::<HashSet<_>>(),
                )
            });
            self.selection = range.unwrap_or_else(|| std::iter::once(id).collect());
            // Anchor stays put so the user can grow/shrink the same range.
        } else {
            self.selection.clear();
            self.selection.insert(id);
            self.select_anchor = Some(id);
        }
        // Primary follows the clicked row when it stayed selected; a Cmd-click that
        // deselected the active row hands primary to any remaining member.
        if self.selection.contains(&id) {
            self.set_primary(Some(id));
        } else {
            let next = self.selection.iter().copied().next();
            self.set_primary(next);
        }
    }

    /// Drop the whole selection and the inspector's primary row. Called when the
    /// user clicks the empty space below the rows or presses Escape, so nothing
    /// stays perma-highlighted once they click away from the songs.
    pub(crate) fn clear_selection(&mut self) {
        self.selection.clear();
        self.select_anchor = None;
        self.set_primary(None);
    }

    /// True when an open popup or modal should own the Escape key this frame, so
    /// the table doesn't steal it to clear the selection out from under them.
    fn escape_consumed_elsewhere(&self) -> bool {
        self.column_menu.is_some()
            || self.col_filter_open.is_some()
            || self.convert_modal.is_some()
            || self.batch_convert.is_some()
            || self.confirm_delete.is_some()
            || self.confirm_usb_delete.is_some()
            || self.confirm_usb_playlist_delete.is_some()
            || self.confirm_usb_convert.is_some()
            || self.confirm_vinyl_edit.is_some()
            || self.collect_wanted.is_some()
            || self.settings_open
            || !self.artwork_queue.is_empty()
    }

    /// Keep only the rows passing every active per-column filter. Each filter is
    /// a case-insensitive substring match against that column's displayed text
    /// (`TrackRow::filter_text`); multiple active columns are AND-ed. A needle
    /// wrapped in double quotes ("...") instead matches the whole cell exactly
    /// (still case-insensitive) — used by the player's title link so an album
    /// named like a common word doesn't pull in half the catalog. No active
    /// filters returns `rows` untouched.
    pub(crate) fn apply_col_filters(&self, rows: Vec<TrackRow>) -> Vec<TrackRow> {
        if self.col_filters.is_empty() {
            return rows;
        }
        // Lower-case each needle once rather than per row.
        let needles: Vec<(TableColumn, String)> = self
            .col_filters
            .iter()
            .filter(|(_, v)| !v.trim().is_empty())
            .map(|(c, v)| (*c, v.trim().to_lowercase()))
            .collect();
        if needles.is_empty() {
            return rows;
        }
        rows.into_iter()
            .filter(|r| {
                // Different columns AND together; within one column, a comma lets
                // several values OR together (e.g. the Quality column's "~320?,
                // lossy" to show every likely-transcoded copy in one filter).
                needles.iter().all(|(col, n)| {
                    // What the cell shows, which a restyled column rewords.
                    let reworded = self.config.column_styles.get(col.key()).and_then(|st| r.reworded(*col, st));
                    let hay = reworded.as_deref().unwrap_or_else(|| r.filter_text(*col)).to_lowercase();
                    // Fully-quoted needle: exact whole-cell match, no comma
                    // splitting (so an album title containing a comma stays one
                    // needle rather than OR-ing its halves).
                    if let Some(exact) = n
                        .strip_prefix('"')
                        .and_then(|s| s.strip_suffix('"'))
                        .filter(|s| !s.is_empty() && !s.contains('"'))
                    {
                        return hay == exact;
                    }
                    let mut alts = n.split(',').map(str::trim).filter(|s| !s.is_empty());
                    let mut any = false;
                    let matched = alts.any(|alt| {
                        any = true;
                        // A quoted alternative is a whole-cell match too, so a
                        // key list like "1A", "2A" can't take 11A and 12A along.
                        match alt.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                            Some(exact) if !exact.is_empty() => hay == exact,
                            _ => hay.contains(alt),
                        }
                    });
                    // An all-comma/blank needle has no real alternatives → don't filter.
                    !any || matched
                })
            })
            .collect()
    }

    /// Sort `self.rows` in place per `self.sort`. Text columns sort
    /// case-insensitively; the numeric/key columns sort by their raw value (so
    /// `None`/"—" clusters at one end). The sort is stable, so within equal keys
    /// rows keep their prior (catalog/playlist) order. A `None` sort is a no-op,
    /// leaving the natural order untouched.
    pub(crate) fn apply_sort(&mut self) {
        let Some((col, asc)) = self.sort else {
            self.rows.sort_by_key(|r| r.natural);
            return;
        };
        use std::cmp::Ordering;
        let ci = |a: &str, b: &str| a.to_lowercase().cmp(&b.to_lowercase());
        let fcmp = |a: Option<f32>, b: Option<f32>| match (a, b) {
            (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(Ordering::Equal),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        };
        self.rows.sort_by(|a, b| {
            let ord = match col {
                SortColumn::Artist => ci(&a.artist, &b.artist),
                SortColumn::Title => ci(&a.title, &b.title),
                SortColumn::Album => ci(&a.album, &b.album),
                SortColumn::Genre => ci(&a.genre, &b.genre),
                SortColumn::Format => ci(format_label(a.format), format_label(b.format)),
                SortColumn::Duration => a.dur_ms.cmp(&b.dur_ms),
                SortColumn::Bitrate => a.bitrate_val.cmp(&b.bitrate_val),
                SortColumn::Notes => ci(&a.notes, &b.notes),
                SortColumn::Tags => ci(&a.tags, &b.tags),
                SortColumn::Added => a.added_at.cmp(&b.added_at),
                SortColumn::Key => a.key_sort.cmp(&b.key_sort),
                SortColumn::Bpm => fcmp(a.bpm_val, b.bpm_val),
                // Severity rank: descending floats likely-transcodes to the top.
                SortColumn::Quality => a.quality_sort.cmp(&b.quality_sort),
            };
            let ord = if asc { ord } else { ord.reverse() };
            ord.then(a.natural.cmp(&b.natural))
        });
    }

    /// The default sort to seed `self.sort` with on launch, resolved from the
    /// saved config. `None` (the shipped default) leaves the natural
    /// catalog/playlist order untouched; an unknown or unsortable saved key
    /// falls back to `None` too.
    pub(crate) fn default_sort(&self) -> Option<(SortColumn, bool)> {
        let key = self.config.default_sort.trim();
        if key.is_empty() {
            return None;
        }
        let col = TableColumn::from_key(key)?.sort_column()?;
        Some((col, self.config.default_sort_ascending))
    }

    /// Handle a click on a sortable header: the same column cycles
    /// ascending → descending → unsorted; a different column starts ascending.
    /// Re-sorts the current rows without hitting the catalog.
    pub(crate) fn toggle_sort(&mut self, col: SortColumn) {
        self.sort = match self.sort {
            Some((c, true)) if c == col => Some((col, false)),
            Some((c, false)) if c == col => None,
            _ => Some((col, true)),
        };
        self.apply_sort();
    }

    /// Rebuild `column_order`/`hidden_columns` from the saved config, tolerating a
    /// stale layout: unknown keys are dropped and any column missing from the
    /// saved order is appended, so the table always shows every column this build
    /// knows about. An empty or absent config yields the default order with
    /// nothing hidden.
    pub(crate) fn load_column_layout(&mut self) {
        let mut order: Vec<TableColumn> = self
            .config
            .column_order
            .iter()
            .filter_map(|k| TableColumn::from_key(k))
            .collect();
        // Append any column not already present (config from an older build, or a
        // column added since it was written) so the layout scales with the build.
        for c in TableColumn::DEFAULT_ORDER {
            if !order.contains(&c) {
                order.push(c);
            }
        }
        self.column_order = order;
        self.hidden_columns = self
            .config
            .hidden_columns
            .iter()
            .filter_map(|k| TableColumn::from_key(k))
            .collect();
        self.column_widths = self
            .config
            .column_widths
            .iter()
            .filter_map(|(k, &w)| TableColumn::from_key(k).map(|c| (c, w)))
            .collect();
    }

    /// Persist the user's track-table column widths to config. Called after a
    /// resize settles (the drag ended), so a single drag writes the TOML once
    /// rather than every frame. Save failure is non-fatal.
    pub(crate) fn save_column_widths(&mut self) {
        self.config.column_widths = self
            .column_widths
            .iter()
            .map(|(c, &w)| (c.key().to_string(), w))
            .collect();
        let _ = self.config.save();
    }

    /// Persist the current column layout to config after a reorder or show/hide.
    /// Save failure is non-fatal — it only affects whether the layout survives the
    /// next launch.
    pub(crate) fn save_column_layout(&mut self) {
        self.config.column_order = self
            .column_order
            .iter()
            .map(|c| c.key().to_string())
            .collect();
        self.config.hidden_columns = self
            .hidden_columns
            .iter()
            .map(|c| c.key().to_string())
            .collect();
        let _ = self.config.save();
        // egui_extras keeps its live widths by position: without a reset a
        // moved column would take on the width of the slot it landed in.
        self.reset_column_widths = true;
    }

    /// The Columns popup, opened by right-clicking any table header. On the
    /// left every column in its current order: drag the ⠿ handle to reorder,
    /// toggle the checkbox to show or hide, click the name to pick the column.
    /// On the right the picked column's look (the right-clicked one to start
    /// with), its row in the list filled to meet the pane. Changes persist
    /// immediately. Closed via its X or Escape.
    pub(crate) fn show_column_menu(&mut self, ctx: &egui::Context) {
        let Some((pos, mut sel)) = self.column_menu else { return };
        let mut styles = self.config.column_styles.clone();
        let mut wave_mode = self.config.waveform_color_mode;
        let mut restyled = false;
        // Work on clones so the window closure can borrow these freely; write back
        // to `self` (and persist) only if something actually changed.
        let mut order = self.column_order.clone();
        let mut hidden = self.hidden_columns.clone();
        let mut open = true;
        let mut changed = false;
        let mut reset = false;

        let mut stays = true;
        crate::ui::window::Window::new("Columns")
            .id(egui::Id::new("column_reorder_popup"))
            .title_bar(false)
            .dismiss_on_escape(&mut stays)
            .at(egui::Align2::LEFT_TOP, pos)
            .auto_sized()
            .show(ctx, |ui| {
                use crate::ui::tokens::{color, font, radius, space};
                // The list and the pane touch, so the picked row's fill runs
                // into the pane; each side puts the spacing back for itself.
                // The grid both sides are laid on: the same padding above the
                // titles and under the buttons, one title line, one bottom
                // line. Gaps are spelled out, so neither side's own spacing
                // can move a line.
                let gap = std::mem::replace(&mut ui.spacing_mut().item_spacing, egui::Vec2::ZERO).x;
                let title = |ui: &mut egui::Ui, text: &str, w: f32| {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, COLUMNS_TITLE_H), egui::Sense::hover());
                    let font = font::strong(font::headline().size);
                    let text = crate::ui::text::truncated(ui, text, font, color::LABEL, w, true);
                    ui.painter().galley(
                        egui::pos2(rect.left(), rect.center().y - text.size().y / 2.0),
                        text,
                        color::LABEL,
                    );
                };
                ui.horizontal_top(|ui| {
                let list = ui.vertical(|ui| {
                ui.set_width(170.0);
                ui.add_space(COLUMNS_PAD);
                ui.horizontal(|ui| {
                    ui.add_space(COLUMNS_INSET);
                    title(ui, "Columns", ui.available_width());
                });
                ui.add_space(space::S3);
                ui.spacing_mut().item_spacing.x = gap;

                let visible_count = order.iter().filter(|c| !hidden.contains(c)).count();
                // Which row is mid-drag, if any (payload set by the ⠿ sources below).
                let dragging: Option<usize> =
                    egui::DragAndDrop::payload::<usize>(ui.ctx()).map(|p| *p);
                // The insertion gap the pointer hovered last frame drives this
                // frame's placeholder line and make-room animation — rects aren't
                // known until rows are laid out, and one frame of lag is invisible.
                let gap_memory = egui::Id::new("col_reorder_gap_pos");
                let prev_to: Option<usize> = ui
                    .data(|d| d.get_temp::<Option<usize>>(gap_memory))
                    .flatten();
                // Rows sit directly on the window background (no inset box) with a
                // full-width rounded hover highlight, like a native menu. The drop
                // is handled by hand below rather than via `dnd_drop_zone` because
                // the zone paints its own boxy fill that fights this look.
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let row_h = 24.0;
                    let mut to: Option<usize> = None;
                    let mut row_rects: Vec<egui::Rect> = Vec::with_capacity(order.len());
                    // A make-room gap is one row step tall so neighbours part
                    // exactly far enough for the dragged row to fit where the line
                    // shows.
                    let gap_h = row_h + ui.spacing().item_spacing.y;
                    // Animated spacer before row `idx` (or after the last row). The
                    // gap the pointer is over eases open — pushing rows out of the
                    // way — while every other gap eases shut, and a drop-position
                    // line fades in with it.
                    let gap = |ui: &mut egui::Ui, idx: usize| {
                        let target = if dragging.is_some() && prev_to == Some(idx) {
                            gap_h
                        } else {
                            0.0
                        };
                        let h = ui.ctx().animate_value_with_time(
                            egui::Id::new(("col_reorder_gap", idx)),
                            target,
                            0.12,
                        );
                        if h > 0.5 {
                            let (rect, _) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), h),
                                egui::Sense::hover(),
                            );
                            let color = ui
                                .visuals()
                                .selection
                                .stroke
                                .color
                                .gamma_multiply((h / gap_h).clamp(0.0, 1.0));
                            ui.painter().hline(
                                rect.x_range(),
                                rect.center().y,
                                egui::Stroke::new(2.0, color),
                            );
                        }
                    };
                    for (idx, &col) in order.iter().enumerate() {
                        gap(ui, idx);
                        // Reserve a paint slot so the hover highlight can be drawn
                        // *behind* the row once its rect is known.
                        let bg = ui.painter().add(egui::Shape::Noop);
                        // Lay out each row by hand so that *only* the ⠿ handle is a
                        // drag source — making the whole row (checkbox included)
                        // draggable meant a press on the checkbox started a drag
                        // instead of toggling visibility.
                        let row = ui.horizontal(|ui| {
                            ui.set_min_height(row_h);
                            // The row's left edge is the title's and the button's.
                            // Less the handle glyph's own 2 pt side bearing, so
                            // its dots, not its box, sit on that edge.
                            ui.add_space(COLUMNS_INSET - 2.0);
                            let src_id = egui::Id::new(("col_reorder_item", col));
                            ui.dnd_drag_source(src_id, idx, |ui| {
                                let handle = ui.label(egui::RichText::new("⠿").weak());
                                // A grab cursor on the handle signals it's the
                                // draggable part, not the label.
                                handle.on_hover_cursor(egui::CursorIcon::Grab);
                                // Mid-drag this content floats with the pointer, so
                                // add the column name to make a readable preview.
                                if ui.ctx().is_being_dragged(src_id) {
                                    ui.label(col.menu_label());
                                }
                            });
                            // Fade the static copy of the row being dragged (after
                            // the drag source, so the floating preview stays solid).
                            if dragging == Some(idx) {
                                ui.set_opacity(0.35);
                            }
                            let mut vis = !hidden.contains(&col);
                            // Never let the user hide the last visible column — an
                            // empty table has no header to right-click to reopen
                            // this menu.
                            let enabled = !vis || visible_count > 1;
                            if ui
                                .add_enabled(enabled, egui::Checkbox::without_text(&mut vis))
                                .changed()
                            {
                                if vis {
                                    hidden.remove(&col);
                                } else {
                                    hidden.insert(col);
                                }
                                changed = true;
                            }
                            // The rest of the row names the column and picks
                            // it for the pane; a restyled column shows a
                            // sample of its look at the row's end.
                            let (name, resp) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), row_h),
                                egui::Sense::click(),
                            );
                            let body = font::body().size;
                            ui.painter().text(
                                name.left_center(),
                                egui::Align2::LEFT_CENTER,
                                col.menu_label(),
                                if col == sel { font::strong(body) } else { font::body() },
                                // A hidden column is still a function to read.
                                if vis { color::LABEL } else { color::LABEL_2 },
                            );
                            if let Some(st) = styles.get(col.key()).filter(|_| col != TableColumn::Cover) {
                                let mut sample = st.font();
                                sample.size = sample.size.min(body);
                                ui.painter().text(
                                    // Inside the row's fill by the inset its text starts at.
                                    name.right_center() - egui::vec2(space::S3 + COLUMNS_INSET, 0.0),
                                    egui::Align2::RIGHT_CENTER,
                                    "Aa",
                                    sample,
                                    st.ink().unwrap_or(color::LABEL),
                                );
                            }
                            if resp.clicked() {
                                sel = col;
                            }
                        });
                        // The hover highlight spans the whole content width, not
                        // just the widgets, so the row reads as one target.
                        let full = egui::Rect::from_x_y_ranges(
                            ui.max_rect().x_range(),
                            row.response.rect.y_range(),
                        )
                        .expand2(egui::vec2(0.0, 1.0));
                        // The picked row carries the selection fill, like the
                        // sidebar's; a pointed-at one the hover fill. Both stop
                        // short of the divider, at the window's radius less its
                        // margin (LG 14 - 10 is XS).
                        let fill = if col == sel {
                            Some(ui.visuals().selection.bg_fill)
                        } else if dragging.is_none() && ui.rect_contains_pointer(full) {
                            Some(ui.visuals().widgets.hovered.weak_bg_fill)
                        } else {
                            None
                        };
                        if let Some(fill) = fill {
                            ui.painter().set(
                                bg,
                                egui::Shape::rect_filled(
                                    full.with_max_x(full.right() - space::S3),
                                    egui::Rounding::same(radius::XS),
                                    fill,
                                ),
                            );
                        }
                        row_rects.push(full);
                    }
                    gap(ui, order.len());
                    // Which gap is the pointer over? Compare against row centers
                    // (not row rects) so the answer stays stable while the pointer
                    // crosses the animated gaps between rows.
                    if dragging.is_some() {
                        if let Some(p) = ui.input(|i| i.pointer.interact_pos()) {
                            let zone = row_rects
                                .iter()
                                .fold(egui::Rect::NOTHING, |a, r| a.union(*r));
                            if zone.expand(12.0).contains(p) {
                                let mut t = row_rects.len();
                                for (i, r) in row_rects.iter().enumerate() {
                                    if p.y < r.center().y {
                                        t = i;
                                        break;
                                    }
                                }
                                to = Some(t);
                            }
                        }
                    }
                    ui.data_mut(|d| d.insert_temp(gap_memory, to));
                    // Any pointer release ends the drag: always take the payload so
                    // it can't go stale, and reorder only if it landed on a gap.
                    if ui.input(|i| i.pointer.any_released()) {
                        if let Some(from) = egui::DragAndDrop::take_payload::<usize>(ui.ctx()) {
                            let from = *from;
                            if let Some(mut t) = to {
                                // Removing the source first shifts later indices
                                // down by one.
                                if t > from {
                                    t -= 1;
                                }
                                let item = order.remove(from);
                                order.insert(t.min(order.len()), item);
                                changed = true;
                            }
                        }
                    }
                });

                ui.add_space(space::S3);
                ui.horizontal(|ui| {
                    ui.add_space(COLUMNS_INSET);
                    if crate::ui::button::button(ui, "Reset to default").clicked() {
                        reset = true;
                    }
                });
                ui.add_space(COLUMNS_PAD);
                });
                // The pane is the window's own surface, parted from the list
                // by a hairline: no fill of its own for the controls to sink into.
                let pane = egui::Frame::none()
                    .inner_margin(COLUMNS_PAD)
                    .show(ui, |ui| ui.vertical(|ui| {
                        ui.set_width(STYLE_LABEL_W + STYLE_CONTROL_W);
                        // As tall as the list, so the two buttons share a bottom line.
                        let bottom = ui.max_rect().top() + list.response.rect.height() - 2.0 * COLUMNS_PAD;
                        let had = styles.get(sel.key()).cloned();
                        let mut st = had.clone().unwrap_or_default();
                        ui.horizontal(|ui| {
                            title(ui, sel.menu_label(), ui.available_width() - COLUMNS_TITLE_H);
                            if crate::ui::icon::close_button(ui, "Close") {
                                open = false;
                            }
                        });
                        ui.add_space(space::S3);
                        column_style_ui(ui, sel, &mut st, &mut wave_mode);
                        // On the list's button's line, against the controls' right edge.
                        let rest = egui::vec2(ui.available_width(), (bottom - ui.cursor().top()).max(0.0));
                        ui.allocate_ui_with_layout(rest, egui::Layout::bottom_up(egui::Align::Max), |ui| {
                            if crate::ui::button::button_enabled(ui, had.is_some(), "Reset column").clicked() {
                                st = Default::default();
                            }
                        });
                        // The stock look is no entry at all.
                        let now = (st != Default::default()).then_some(st);
                        if now != had {
                            match now {
                                Some(st) => styles.insert(sel.key().to_string(), st),
                                None => styles.remove(sel.key()),
                            };
                            restyled = true;
                        }
                    }));
                ui.painter().vline(
                    pane.response.rect.left(),
                    pane.response.rect.y_range(),
                    egui::Stroke::new(1.0, color::separator_opaque()),
                );
                });
            });

        if reset {
            order = TableColumn::DEFAULT_ORDER.to_vec();
            hidden.clear();
            styles.clear();
            restyled = true;
            changed = true;
            // Also drop any saved widths so reset restores the default sizing;
            // the table clears egui_extras' live state next frame so the change
            // shows immediately rather than after a rebuild.
            self.column_widths.clear();
            self.column_widths_dirty = false;
            self.reset_column_widths = true;
            self.save_column_widths();
        }
        if changed {
            self.column_order = order;
            self.hidden_columns = hidden;
            self.save_column_layout();
        }
        if restyled || wave_mode != self.config.waveform_color_mode {
            self.config.column_styles = styles;
            self.config.waveform_color_mode = wave_mode;
            self.save_config();
        }
        self.column_menu = (open && stays).then_some((pos, sel));
    }

    /// The Key filter's harmonic preset for the current song — the playing
    /// track, else the inspector's — as `(its key label, the filter text)`:
    /// every Camelot position `Camelot::compatible_with` it, quoted so each
    /// alternative matches a whole cell. `None` without a keyed current song.
    pub(crate) fn harmonic_preset(&self) -> Option<(String, String)> {
        let playing = self.audio.as_ref().and_then(|a| a.current());
        let row_key = |id: Id| self.rows.iter().find(|r| r.id == id).and_then(|r| r.camelot);
        let current = playing
            .and_then(row_key)
            .or_else(|| self.selected.and_then(row_key))
            .or_else(|| {
                self.selected_track
                    .as_ref()
                    .and_then(|t| t.analysis.as_ref())
                    .and_then(|a| a.key)
                    .map(|k| k.camelot())
            })?;
        let keys: Vec<String> = (1..=12u8)
            .flat_map(|number| [false, true].map(|major| Camelot { number, major }))
            .filter(|c| c.compatible_with(current))
            .map(|c| format!("\"{}\"", c.label()))
            .collect();
        Some((current.label(), keys.join(", ")))
    }

    /// Draws the per-column filter search bar opened by double-clicking a header.
    /// A tiny anchored bar with one text field; typing live-filters the table by
    /// substring match against that column's values. Closes on Escape, the × /
    /// close button, or a click outside the bar — the filter itself persists
    /// (the header keeps its ⌕ marker) until cleared with ×.
    pub(crate) fn show_col_filter_popup(&mut self, ctx: &egui::Context) {
        let Some(popup) = self.col_filter_open.take() else {
            return;
        };
        let ColFilterPopup { col, pos, focus } = popup;
        // Edit a clone of the column's current filter text; write back only if it
        // changed, mirroring `show_column_menu`'s clone-then-commit pattern.
        let mut text = self.col_filters.get(&col).cloned().unwrap_or_default();
        let mut open = true;
        let mut changed = false;
        let mut clear = false;
        // Remember the bar's rect so a click anywhere else this frame closes it.
        let mut bar_rect = egui::Rect::NOTHING;
        // The Key column's one-click preset: the current song's harmonic
        // neighbours. Resolved before the window closure borrows `text`.
        let harmonic = (col == TableColumn::Key).then(|| self.harmonic_preset()).flatten();
        let vinyl_mode = self.config.vinyl_mode;

        // Escape closes the bar; the filter stays.
        let mut stays = true;
        crate::ui::window::Window::new(format!("Filter · {}", col.label()))
            .id(egui::Id::new("col_filter_popup"))
            .title_bar(false)
            .dismiss_on_escape(&mut stays)
            .at(egui::Align2::LEFT_TOP, pos)
            .show(ctx, |ui| {
                // The Quality column filters by verdict, so offer one-click presets
                // (and the legend) instead of making the user remember the chip
                // labels. The free-text field below still works for anything else.
                if let Some((label, keys)) = &harmonic {
                    if ui
                        .button(format!("Mixes with {label}"))
                        .on_hover_note(if vinyl_mode {
                            "Keys as tagged; the green cells follow vinyl mode"
                        } else {
                            "Same key, its relative, and one step either way on the wheel"
                        })
                        .clicked()
                    {
                        text = keys.clone();
                        changed = true;
                    }
                    ui.add_space(2.0);
                }
                if col == TableColumn::Quality {
                    quality_legend_ui(ui);
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui
                            .button(crate::ui::icon_label(icons::WARNING, "Likely transcoded"))
                            .on_hover_note("Show only ~320? and lossy copies")
                            .clicked()
                        {
                            text = "~320?, lossy".into();
                            changed = true;
                        }
                        if ui.button("lossy").clicked() {
                            text = "lossy".into();
                            changed = true;
                        }
                        if ui.button("~320?").clicked() {
                            text = "~320?".into();
                            changed = true;
                        }
                        if ui.button("clean").clicked() {
                            text = "clean".into();
                            changed = true;
                        }
                    });
                    ui.add_space(2.0);
                }
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(format!("Filter {}", col.label()))
                            .small()
                            .weak(),
                    );
                    let edit = ui.add(
                        crate::ui::field::Field::singleline(&mut text)
                            .hint("contains… or \"exact\"")
                            .width(150.0),
                    );
                    // Grab the keyboard the frame the bar opens so the user can
                    // type immediately; Enter dismisses the bar (filter stays).
                    if focus {
                        edit.request_focus();
                    }
                    if edit.changed() {
                        changed = true;
                    }
                    if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        open = false;
                    }
                    // × clears this column's filter and closes the bar.
                    if ui.small_button("×").clicked() {
                        clear = true;
                    }
                });
                // Keep the rect inclusive of everything drawn this frame.
                bar_rect = ui.min_rect();
            });

        // A press outside the bar dismisses it (the reorder menu uses Escape /
        // its own close box; here we also honour click-away for a lightweight feel).
        // Skip on the opening frame (`focus`), whose own header double-click press
        // lands outside the just-created bar and would close it instantly.
        let clicked_away = !focus
            && ctx.input(|i| i.pointer.any_pressed())
            && ctx
                .input(|i| i.pointer.interact_pos())
                .is_none_or(|p| !bar_rect.contains(p));

        if clear {
            self.col_filters.remove(&col);
            self.reload();
            return; // bar closed.
        }
        if changed {
            if text.trim().is_empty() {
                self.col_filters.remove(&col);
            } else {
                self.col_filters.insert(col, text);
            }
            self.reload();
        }
        // Re-arm the open state for next frame unless something closed the bar.
        if open && stays && !clicked_away {
            self.col_filter_open = Some(ColFilterPopup {
                col,
                pos,
                focus: false,
            });
        }
    }

    /// Draws the catalog table. Returns the file paths to hand to a native
    /// drag-out when the user started dragging a row this frame (`None` otherwise);
    /// the caller fires the drag after the panel closure so no borrows are live
    /// during AppKit's nested drag loop.
    /// The table's own filter bar, drawn immediately above the rows.
    ///
    /// The toolbar box searches: it spans songs, records and Discogs, and
    /// picking a hit *navigates* to the thing rather than narrowing anything
    /// (see `search_box.rs`). That left the Library with no way to say "show me
    /// only these rows" — the vinyl view has had exactly that as a second field
    /// beside its grid all along, so this is the same pattern for the table.
    ///
    /// Live as you type, applied on the keystroke: narrowing is an in-memory
    /// pass over the rows the view holds (see `load_rows`), and the bar draws
    /// before the rows, so they change in the same frame. Per-column filters
    /// (double-click a header) stack on top of it, and the bar's own "Clear
    /// filters" button clears both at once: it sits beside the filters it
    /// undoes, not up in the toolbar with the search box.
    pub(crate) fn draw_table_filter_bar(&mut self, ui: &mut egui::Ui) {
        use crate::ui::tokens::{font, space};
        ui.horizontal(|ui| {
            ui.add_space(space::S2);
            // A quiet, footnote-sized box: it narrows the rows beneath it
            // and reads as part of that surface, not as a second search
            // field competing with the toolbar's. Tighter inset than the
            // standard field so the row above the table stays low.
            let field = ui.add(
                crate::ui::field::Field::singleline(&mut self.filter)
                    .width(180.0)
                    .font(font::footnote())
                    .margin(egui::Margin::symmetric(space::S3, space::S2))
                    .quiet()
                    .hint("Filter these tracks"),
            );
            field.clone().on_hover_note(
                "Narrow the table by artist, title, album or filename",
            );
            // The search popup just handed its query over: put the caret in the
            // field with the text selected, so the filter can be refined or
            // replaced without a trip to the mouse.
            if std::mem::take(&mut self.focus_table_filter) {
                crate::ui::field::focus_select_all(ui.ctx(), &field, &self.filter);
            }
            if field.changed() {
                self.reload();
            }
            // The ✖ is the square glyph button, and the square is allocated
            // empty while the field has no text, so nothing right of it shifts
            // as a filter is typed or cleared (a 22 pt slot under a 31 pt
            // small_button moved the Clear button 20 pt).
            let side = ui.spacing().interact_size.y;
            if self.filter.is_empty() {
                ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
            } else if crate::ui::button::glyph(ui, "✖", true)
                .on_hover_note("Clear the filter")
                .clicked()
            {
                self.filter.clear();
                self.reload();
            }
            // What the filter is actually hiding. Only worth saying while
            // something is active — an unfiltered table already reads its
            // count off the toolbar.
            let active_cols = self.col_filters.values().filter(|v| !v.trim().is_empty()).count();
            // Column filters have no field of their own to clear from (they
            // live behind a header double-click), so a button beside the
            // caption that names them undoes them all, text filter included.
            // This rescues a forgotten column filter that leaves the table
            // looking empty. It comes before the count, with one label, so it
            // holds still while the count beside it changes under typing.
            if active_cols > 0
                && crate::ui::button::compact(ui, "Clear filters", false)
                    .on_hover_note("Clear the filter and every column filter")
                    .clicked()
            {
                self.filter.clear();
                self.col_filters.clear();
                self.reload();
            }
            if !self.filter.trim().is_empty() || active_cols > 0 {
                let mut note = format!("{} shown", self.rows.len());
                if active_cols > 0 {
                    note.push_str(&format!(
                        " · {active_cols} column filter{}",
                        if active_cols == 1 { "" } else { "s" }
                    ));
                }
                ui.label(
                    egui::RichText::new(note)
                        .small()
                        .color(crate::ui::tokens::color::LABEL_3),
                );
            }
        });
        // A little more air between the box and the header row it sits on.
        ui.add_space(space::S3);
    }

    pub(crate) fn draw_table(&mut self, ui: &mut egui::Ui) {
        let mut open_convert_for: Option<Id> = None;
        let mut open_inspector = false;
        // What a double-click on a row does: the Settings choice, any mix.
        let dbl_plays = self.config.double_click_does(config::DoubleClick::Play);
        let dbl_inspects = self.config.double_click_does(config::DoubleClick::Inspector);
        let dbl_releases = self.config.double_click_does(config::DoubleClick::Release);
        // Keyboard: ↑ ↓ (and W S) move the selection one row through the
        // table as shown, ⏎ plays the selected song. The move is a plain
        // click on that row, so the inspector and the sidebar follow the way
        // they do for the pointer. Not while a record sheet is up (its own
        // keys), nor while a field has focus. Before `scroll_to_track` is
        // taken below, so the row it lands on is scrolled into view now.
        if self.vinyl_sheet.is_none() && !crate::ui::field::wants_keyboard_input(ui.ctx()) {
            let (up, down, enter) = ui.ctx().input_mut(|i| {
                (
                    i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
                        | i.consume_key(egui::Modifiers::NONE, egui::Key::W),
                    i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
                        | i.consume_key(egui::Modifiers::NONE, egui::Key::S),
                    i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                )
            });
            if up != down && !self.rows.is_empty() {
                let last = self.rows.len() - 1;
                let at = self
                    .selected
                    .and_then(|id| self.rows.iter().position(|r| r.id == id));
                let next = match (at, down) {
                    (None, true) => 0,
                    (None, false) => last,
                    (Some(i), true) => (i + 1).min(last),
                    (Some(i), false) => i.saturating_sub(1),
                };
                let id = self.rows[next].id;
                self.apply_click_selection(id, egui::Modifiers::NONE);
                self.scroll_to_track = Some(id);
            }
            if enter {
                let song = self
                    .selected
                    .and_then(|id| self.rows.iter().find(|r| r.id == id))
                    .map(|r| (r.id, r.source_path.clone()));
                if let Some((id, path)) = song {
                    self.play_track(id, path);
                }
            }
        }
        // A pending jump-to-row (e.g. from the vinyl grid's "in catalog" badge):
        // taken once so the table scrolls to it this frame and not forever after.
        // The table body is virtualized (only visible rows are built), so an
        // off-screen target's row closure never runs — we must steer the scroll
        // at the builder level via `scroll_to_row` using the row's index.
        let scroll_to_index = self
            .scroll_to_track
            .take()
            .and_then(|id| self.rows.iter().position(|r| r.id == id));
        // Each view keeps its own scroll position. egui keys the table's
        // scroll state by widget id, and the table has one id in every view
        // (its column widths must be shared), so without this a switch landed
        // the new view at the old view's offset and coming back lost your
        // place — the list read as rebuilt on every click. On the first frame
        // of a view, hand egui the offset it had when last shown (the top,
        // for a view never shown); every frame, remember where it is now.
        let restore_scroll = (self.table_scroll_view.as_ref() != Some(&self.view))
            .then(|| self.table_scroll.get(&self.view).copied().unwrap_or(0.0));
        // The row that received a plain (non-drag) click this frame. Selection is
        // resolved after the table with modifiers; a drag sets a DnD payload
        // instead (consumed by the playlist sidebar or the native drag-out).
        let mut clicked_id: Option<Id> = None;
        // Loads happen inside the row closure; collect (id, needs_load) into a
        // queue so we don't need &mut self inside the closure.
        let mut needs_cover_load: Vec<Id> = Vec::new();
        // Set when the user clicks a cover's play/stop overlay; acted on after the
        // table (playback control needs `&mut self`, unavailable in the closure).
        let mut preview_request: Option<(Id, PathBuf)> = None;
        // Snapshot of which row is loading/playing so the overlay can render the
        // right glyph without borrowing `self.audio` inside the closure.
        let audio_enabled = self.audio.is_some();
        let preview_state = |id: Id| -> PlayState {
            self.audio
                .as_ref()
                .map_or(PlayState::Idle, |a| a.state_for(id))
        };
        let ctx_clone = ui.ctx().clone();
        // Right-click context-menu state. `menu_action` is filled inside the row
        // closure and applied after the table. The snapshots let the menu build
        // its "Add to playlist" submenu and decide which playlist-only items to
        // show without borrowing `self` mutably inside the closure.
        let mut menu_action: Option<TrackMenuAction> = None;
        // track → Discogs release, so the menu can offer "Add to Discogs
        // wantlist" only for tracks whose release is actually known — and the
        // two membership sets, so it can say when that record is already yours.
        let track_releases = &self.track_releases;
        let vinyl_owned_tracks = &self.vinyl_owned_tracks;
        let vinyl_wanted_tracks = &self.vinyl_wanted_tracks;
        // Cmd/Ctrl+C copies the selected rows the same way the "Copy"
        // context-menu item does (Artist – Title, one per line). On native eframe
        // the OS copy shortcut arrives as an `Event::Copy`, not a Key::C press, so
        // we look for that. Skip when a text field has focus so editing a tag still
        // copies the text, not the rows.
        let copy_pressed = ctx_clone.input_mut(|i| {
            let hit = i.events.iter().any(|e| matches!(e, egui::Event::Copy));
            i.events.retain(|e| !matches!(e, egui::Event::Copy));
            hit
        });
        if !crate::ui::field::wants_keyboard_input(&ctx_clone) && copy_pressed {
            let ids: Vec<Id> = if self.selection.is_empty() {
                self.selected.into_iter().collect()
            } else {
                self.selection.iter().copied().collect()
            };
            if !ids.is_empty() {
                menu_action = Some(TrackMenuAction::CopyForSoulseek(ids));
            }
        }
        let menu_playlists: Vec<(Id, String)> = self
            .playlists
            .iter()
            .filter(|p| !p.is_folder)
            .map(|p| (p.id, p.name.clone()))
            .collect();
        let menu_playlist_view = self.view.playlist_id();
        let menu_volumes = &self.usb_volumes;
        // USB rows aren't catalog tracks (synthetic ids, files on the device):
        // catalog actions — convert, analyze, playlists, Discogs, delete — are
        // hidden for them, drag-to-playlist is disabled (⌥ file drag-out still
        // works, it's path-based), and double-click plays instead of opening
        // the convert modal.
        let is_usb = matches!(self.view, LibraryView::Usb(..));
        // The device playlist on view, for its rows' "Remove from playlist".
        let menu_usb_playlist = match &self.view {
            LibraryView::Usb(_, pid) => *pid,
            _ => None,
        };
        // Whether the viewed device is a rekordbox export: only its rows have
        // a database row to convert in place.
        let menu_usb_rekordbox = match &self.view {
            LibraryView::Usb(vol, _) => self
                .usb_volumes
                .iter()
                .any(|v| &v.path == vol && v.is_rekordbox_export),
            _ => false,
        };
        // Reordering ("Move to top/bottom") rewrites the whole playlist order, so
        // only offer it on an unfiltered view where the visible rows are the full
        // list — never on a filtered subset that would drop the hidden tracks. A
        // per-column filter narrows the view just like the global search, so it
        // counts as "filtered" too.
        let menu_unfiltered = self.filter.trim().is_empty() && self.col_filters.is_empty();
        // Header-sort state. `cur_sort` is snapshotted so the header closure can
        // draw the active-column arrow without borrowing `self`; a click is
        // recorded into `header_clicked` and applied after the table.
        let cur_sort = self.sort;
        let mut header_clicked: Option<SortColumn> = None;
        // Set when the Waveform header's mode toggle is clicked: flip the inline
        // waveform colouring between energy and frequency after the table.
        let mut toggle_waveform_mode = false;
        // Which columns have an active per-column filter — snapshotted so the
        // header closure can mark them (a ⌕ glyph) without borrowing `self`.
        let filtered_cols: HashSet<TableColumn> = self.col_filters.keys().copied().collect();
        // Set when a header is right-clicked: the screen position to anchor the
        // column reorder popup. Applied to `self.column_menu` after the table.
        let mut open_col_menu: Option<(egui::Pos2, TableColumn)> = None;
        // Each restyled column's look, keyed for the header and cell closures.
        let col_styles: HashMap<TableColumn, config::ColumnStyle> = self
            .config
            .column_styles
            .iter()
            .filter_map(|(k, st)| TableColumn::from_key(k).map(|c| (c, st.clone())))
            .collect();
        // Each visible header's cell, and the header being dragged sideways (true
        // on the frame it is let go): the column move handled after the table.
        let mut header_cells: Vec<(TableColumn, egui::Rect)> = Vec::new();
        let mut header_drag: Option<(TableColumn, bool)> = None;
        // Set when a header is double-clicked: the column to filter and the screen
        // position to anchor its search bar. Applied to `self.col_filter_open`.
        let mut open_col_filter: Option<(TableColumn, egui::Pos2)> = None;
        // The visible columns in order — the hidden ones are filtered out here so
        // the table builder, header, and body all iterate the same sequence. The
        // menu won't let the user hide the last column, but a hand-edited config
        // could; fall back to the full order so there's always a header to
        // right-click the menu back open from.
        let mut order: Vec<TableColumn> = self
            .column_order
            .iter()
            .copied()
            .filter(|c| !self.hidden_columns.contains(c))
            .collect();
        if order.is_empty() {
            order = self.column_order.clone();
        }
        // The whole multi-selection in visible order, computed once per frame. A
        // drag from any selected row carries this exact list; precomputing avoids
        // re-scanning every row for every visible selected row each frame.
        // The playing song and its key, for the harmonic row tint (see the
        // row body). Read off the rows: a playing song filtered out of the
        // view has no key here, and then nothing is tinted.
        let playing = self.audio.as_ref().and_then(|a| a.current());
        let (playing_camelot, playing_bpm) = playing
            .and_then(|id| self.rows.iter().find(|r| r.id == id))
            .map_or((None, None), |r| (r.camelot, r.bpm_val));
        let vinyl_mode = self.config.vinyl_mode;
        let selected_ordered: Vec<Id> = self
            .rows
            .iter()
            .filter(|x| self.selection.contains(&x.id))
            .map(|x| x.id)
            .collect();
        // The selection's song keys in the same order, for the Tags
        // submenu: a tag is checked when every selected song carries it.
        let selected_keys: Vec<String> = self
            .rows
            .iter()
            .filter(|x| self.selection.contains(&x.id))
            .map(|x| crate::crates::track_song_key(&x.artist, &x.title, self.track_releases.get(&x.id).copied()))
            .collect();
        let menu_sets = &self.crate_sets;
        let menu_db = &self.db_path;
        let song_tags = &self.song_tags;
        const ROW_H: f32 = 28.0;
        const COVER_PX: f32 = 24.0;
        /// Half-extent of the Discogs-match check painted in the cover's corner,
        /// and how far its centre sits in from the artwork's bottom-right. Sized
        /// to read as a mark rather than a badge on a 24px thumbnail: big enough
        /// to be recognisably a tick while scanning a column of covers, small
        /// enough that it never reads as part of the sleeve.
        const DISCOGS_TICK_R: f32 = 2.6;
        const DISCOGS_TICK_INSET: f32 = 5.0;
        /// Padding between the tick and the edge of the disc behind it. Kept
        /// here with the two above because together they decide whether the
        /// badge fits inside the artwork: `INSET >= R + PAD`, or the disc bleeds
        /// over the cover's corner.
        const DISCOGS_TICK_PAD: f32 = 1.5;
        // Color mode for the inline Waveform column, read once per frame (Copy, so
        // capturing it in the row closures doesn't borrow `self`).
        let waveform_color_mode = self.config.waveform_color_mode;
        // Full live render style (colors, gains, height) for the inline waveform
        // cells; `Copy`, so the row closures capture it without borrowing `self`.
        let waveform_style = crate::player::WaveformStyle::from_config(&self.config);

        // Playlist views show a leading order-index gutter and support
        // drag-to-reorder. The index column is structural in every playlist view
        // (so the persisted per-column widths under the playlist id_salt stay
        // aligned), but the live reorder affordance — the insertion line and the
        // drop — only engages when the visible rows ARE the playlist in stored
        // order: a real playlist, no sort override, and no active filter (the same
        // gate as the "Move to top/bottom" menu items).
        let playlist_pid = menu_playlist_view;
        // The leading order gutter is RESERVED in EVERY view — the library and every
        // playlist — at one fixed width, so the data columns line up at the same x
        // everywhere and the shared per-column widths read as truly universal. (It
        // used to be playlist-only and sized to the row count, which shifted every
        // column by a different amount in each view.) The "#" header and the row
        // numbers themselves are only drawn in playlist views (`draw_index`); the
        // library keeps the gutter blank so it reads as plain whitespace there.
        // Drag-to-reorder still only engages on a real playlist in stored order.
        let draw_index = playlist_pid.is_some();
        let reorderable = playlist_pid.is_some() && self.sort.is_none() && menu_unfiltered;
        // Fixed gutter width, independent of the row count so it never changes
        // between views. Numbers sit left-aligned under the "#" header.
        let index_w = 34.0;
        // When the Waveform column leads the row over a blank gutter (library
        // views — no row numbers), its inline paint stretches left across the
        // gutter so the waveform starts at the table's edge instead of
        // hanging ~40px in.
        let waveform_flush_left = !draw_index && order.first() == Some(&TableColumn::Waveform);
        // Per-row vertical bands (full-list index, top y, bottom y) for the
        // visible rows, filled inside the body closure and used after the table to
        // map the cursor onto an insertion slot for the reorder line.
        let mut row_spans: Vec<(usize, f32, f32)> = Vec::new();
        // Screen rect of each visible row, paired with its track id, so a dropped
        // cover image can be mapped onto the row under the cursor (see
        // `handle_file_drop`). Assigned to `self.row_screen_rects` after the table.
        let mut row_rects: Vec<(Id, egui::Rect)> = Vec::new();

        // Each data column's rendered width this frame, read from its header cell
        // rect and reconciled with `self.column_widths` after the table so a
        // user resize is captured and persisted (see below). Cover is fixed-size
        // and excluded.
        let mut observed_widths: Vec<(TableColumn, f32)> = Vec::new();
        // The right-edge cap applied to each column this frame (see the builder
        // below). Kept so the reconciliation can tell a genuine user resize from a
        // width the cap merely clamped — a narrow window must not overwrite the
        // wider size the user actually chose.
        let mut column_caps: HashMap<TableColumn, f32> = HashMap::new();
        // One-shot "Reset to default" signal: clears egui_extras' live widths so
        // the cleared defaults apply this frame (see the builder below).
        let reset_widths = std::mem::take(&mut self.reset_column_widths);

        // Visible width of the table area, measured before the horizontal scroll
        // area is opened (inside it, `available_width` is the unbounded scroll
        // content width, not the viewport). Used to cap how far right a column
        // may be dragged — see `col_max` below.
        let viewport_w = ui.available_width();
        // Whether the viewport lost width since last frame (see the reset
        // in the builder below). Remembered in egui's own memory, not on
        // `self`: it is a fact about this frame's layout, nothing more.
        let viewport_id = ui.id().with("songs_table_viewport_w");
        let viewport_narrowed = ui
            .data_mut(|d| d.get_temp::<f32>(viewport_id))
            .is_some_and(|prev| prev > viewport_w + 0.5);
        ui.data_mut(|d| d.insert_temp(viewport_id, viewport_w));
        // The last visible column is laid out as the remainder (see the
        // builder below); its width is the viewport's doing, not the user's.
        let last_col = order.last().copied();
        // Spacing and scrollbar metrics for that cap, read here because inside the
        // table builder `ui` is mutably borrowed.
        let col_spacing_x = ui.spacing().item_spacing.x;
        let scrollbar_w = ui.spacing().scroll.bar_width;
        // The right margin is the scrollbar plus a little breathing room,
        // so a dragged edge stays clear of the viewport border.
        let right_pad = scrollbar_w + 8.0;

        // When the saved layout overflows the viewport at rest (the inspector
        // open beside the table), the last column would be pushed to its
        // floor and clipped. Instead the flexible columns give first, each in
        // proportion to its slack above its minimum, so the last column stays
        // whole until nothing can give; only then does the table scroll. A
        // column the user resizes while squeezed is held at that width and the
        // squeeze falls on the others. The widths given this frame, and the
        // held columns, live in egui's memory like `viewport_narrowed`:
        // egui_extras reads `Column::initial` only after a reset, so the
        // builder resets on the frame the squeeze changes, and a width the
        // squeeze gave is never written back as the user's choice.
        let squeeze_id = ui.id().with("songs_table_squeeze");
        let (given_last, mut held): (Vec<(TableColumn, f32)>, Vec<TableColumn>) =
            ui.data_mut(|d| d.get_temp(squeeze_id)).unwrap_or_default();
        if reset_widths {
            held.clear();
        }
        let saved = |col: TableColumn| {
            self.column_widths
                .get(&col)
                .copied()
                .unwrap_or_else(|| col.default_width(COVER_PX))
        };
        let slack = |col: TableColumn| (saved(col) - col.min_width(COVER_PX)).max(0.0);
        let rest_overflow = order
            .iter()
            .filter(|&&col| Some(col) != last_col)
            .map(|&col| saved(col) + col_spacing_x)
            .sum::<f32>()
            + index_w
            + col_spacing_x
            + last_col.map_or(0.0, |col| col.min_width(COVER_PX))
            + right_pad
            - viewport_w;
        if rest_overflow <= 0.0 {
            held.clear();
        }
        let flexible: Vec<TableColumn> = order
            .iter()
            .copied()
            .filter(|&col| Some(col) != last_col && col.clips() && !held.contains(&col))
            .collect();
        let total_slack: f32 = flexible.iter().map(|&col| slack(col)).sum();
        let given: Vec<(TableColumn, f32)> = if rest_overflow > 0.0 && total_slack > 0.0 {
            let share = (rest_overflow / total_slack).min(1.0);
            flexible
                .iter()
                .map(|&col| (col, saved(col) - share * slack(col)))
                .collect()
        } else {
            Vec::new()
        };
        let squeeze_changed = given.len() != given_last.len()
            || given
                .iter()
                .zip(&given_last)
                .any(|(a, b)| a.0 != b.0 || (a.1 - b.1).abs() > 0.5);

        // Wrap the table in a horizontal scroll area so a wide column layout
        // (or a narrow window) can be scrolled left/right. The trailing
        // `remainder` spacer fills slack when the window is wide, so the
        // horizontal bar only appears once the columns exceed the viewport.
        // A bar for an overflow narrower than a column gap scrolls to nothing
        // the eye can find. The last column at its minimum overshoots the
        // viewport by a fraction of a point (egui_extras floors the remainder,
        // then clamps it back up), and egui answered with a full-width bar
        // under a table that fit. Judged on last frame's measure, kept in
        // egui's memory like `viewport_narrowed` above.
        let overflow_id = ui.id().with("songs_table_h_overflow");
        let overflow = ui
            .data_mut(|d| d.get_temp::<f32>(overflow_id))
            .unwrap_or(0.0);
        let bar = if overflow < col_spacing_x {
            egui::scroll_area::ScrollBarVisibility::AlwaysHidden
        } else {
            egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded
        };
        let scroll_out = egui::ScrollArea::horizontal()
            .id_salt("songs_table_hscroll")
            .auto_shrink([false, false])
            .scroll_bar_visibility(bar)
            .show(ui, |ui| {
                let mut builder = TableBuilder::new(ui)
                    // One stable id for EVERY view (library and all playlists) so the
                    // persisted per-column widths (saved via egui memory by eframe's
                    // `persistence` feature) are shared globally: resize a column in
                    // one playlist and the same widths apply everywhere. The leading
                    // index gutter is always present as the first column at a constant
                    // width in every view (see below) so the data columns keep the
                    // same positional indices AND the same x-offset in every view.
                    .id_salt("songs_table")
                    .striped(self.config.zebra_rows)
                    .resizable(true)
                    .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
                // Leading fixed-width gutter for the row-order index. Always the first
                // column, at one constant width in every view, so the data columns
                // (and their shared per-column widths) line up at the same x
                // everywhere. Non-resizable so egui_extras doesn't paint a resize
                // separator hairline at its right edge.
                builder = builder.column(Column::exact(index_w).resizable(false));
                // Steer a pending jump (from the vinyl grid) to its row. Done at the
                // builder level because the body is virtualized — an off-screen row's
                // closure never runs, so an in-row `scroll_to_me` couldn't reach it.
                if let Some(idx) = scroll_to_index {
                    builder = builder.scroll_to_row(idx, Some(egui::Align::Center));
                } else if let Some(y) = restore_scroll {
                    builder = builder.vertical_scroll_offset(y);
                }
                // One column per visible entry, in the user's chosen order, then a
                // trailing remainder spacer so the striped rows span the full width.
                //
                // Each column is capped so its right edge — and with it the resize
                // handle the user is holding — can't be dragged past the visible
                // table area. The cap is the space left between the column's own
                // left edge (the gutter plus every column before it, at its current
                // width) and the viewport's right edge, so widening one column
                // stops exactly where it would otherwise scroll itself out of
                // sight. `spec` floors the cap at the column's minimum, so a window
                // too narrow to fit the layout still allows a normal drag.
                let mut x = index_w + col_spacing_x;
                for &col in &order {
                    // The width the squeeze gave this frame, else the saved one.
                    let w = given
                        .iter()
                        .find(|(c, _)| *c == col)
                        .map(|&(_, w)| w)
                        .or_else(|| self.column_widths.get(&col).copied());
                    // The last column reaches the viewport's right edge: it
                    // takes the slack a spacer used to, so its divider is the
                    // table's edge, and it is the column that gives when the
                    // inspector opens beside the table.
                    if Some(col) == last_col {
                        builder = builder.column(col.spec_last(COVER_PX));
                        continue;
                    }
                    let max = (viewport_w - right_pad - x).max(0.0);
                    column_caps.insert(col, max.max(col.min_width(COVER_PX)));
                    builder = builder.column(col.spec(COVER_PX, w, max));
                    x += w.unwrap_or_else(|| col.default_width(COVER_PX)) + col_spacing_x;
                }
                // After "Reset to default", drop egui_extras' own stored widths so
                // the columns fall back to the (now-cleared) defaults this frame.
                // Also whenever the viewport narrows: egui_extras never lets a
                // remainder column shrink below the width its cells used last
                // frame, and the last column's cells fill it, so without this
                // the column kept its stretched width and the table scrolled
                // sideways instead of giving way to the inspector. And whenever
                // the squeeze changes, so the widths it gives take. The reset is
                // lossless, since every width lives in `column_widths` too.
                if reset_widths || viewport_narrowed || squeeze_changed {
                    builder.reset();
                }
                builder
                    .header(HEADER_H, |mut header| {
                        // Each header is clickable to sort by that column (the cover
                        // column isn't sortable) and right-clickable to open the column
                        // reorder popup. The trailing spacer carries no label but is
                        // still a valid right-click target. The file path is
                        // intentionally not a column — it lives in the Info panel and
                        // the right-click menu.
                        // The gutter header cell is always emitted to match the
                        // always-present first column, but the "#" label is only shown
                        // in playlist views — the library leaves it blank.
                        header.col(|ui| {
                            if draw_index {
                                ui.add(
                                    egui::Label::new(egui::RichText::new("#").weak())
                                        .selectable(false),
                                );
                            }
                        });
                        for &col in &order {
                            header.col(|ui| {
                                // Record the column's actual width (egui_extras
                                // sizes each header cell to its column) so a
                                // resize can be captured and persisted globally.
                                // The last column's width is the slack the
                                // viewport left, never a resize to remember.
                                if col != TableColumn::Cover && Some(col) != last_col {
                                    observed_widths.push((col, ui.max_rect().width()));
                                }
                                let resp = if col == TableColumn::Waveform {
                                    // The Waveform header *is* the energy/frequency
                                    // toggle: the whole header cell is clickable and
                                    // flips the inline waveform's colouring between
                                    // energy (loudness) and frequency (spectrum). The
                                    // current mode's glyph is painted full-width and
                                    // centred, matching the other header cells; right-
                                    // click still opens the reorder menu.
                                    let (glyph, tip) = match waveform_color_mode {
                                        config::WaveformColorMode::Energy => (
                                            "⚡",
                                            "Energy waveform (loudness) · click for frequency",
                                        ),
                                        config::WaveformColorMode::Spectrum => (
                                            "≋",
                                            "Frequency waveform (spectrum) · click for energy",
                                        ),
                                    };
                                    // When the inline waveforms stretch left across
                                    // the blank gutter, the header toggle spans the
                                    // same widened rect so glyph and click area stay
                                    // centred over the waveforms. The glyph is
                                    // painted (not laid out) so the extension can't
                                    // inflate the column's measured width.
                                    let mut hdr_rect = ui.max_rect();
                                    if waveform_flush_left {
                                        hdr_rect.min.x -= index_w + ui.spacing().item_spacing.x;
                                    }
                                    let resp = ui.interact(
                                        hdr_rect,
                                        ui.id().with(("hdr", col)),
                                        egui::Sense::click_and_drag(),
                                    );
                                    ui.painter().text(
                                        hdr_rect.center(),
                                        egui::Align2::CENTER_CENTER,
                                        glyph,
                                        egui::TextStyle::Body.resolve(ui.style()),
                                        crate::ui::tokens::color::LABEL_2,
                                    );
                                    if resp.hovered() {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                    if resp.clicked() {
                                        toggle_waveform_mode = true;
                                    }
                                    resp.on_hover_note(tip)
                                } else {
                                    match col.sort_column() {
                                        // Cover: no label, but the whole cell still opens
                                        // the reorder menu on right-click.
                                        None => ui.interact(
                                            ui.max_rect(),
                                            ui.id().with(("hdr", col)),
                                            egui::Sense::click_and_drag(),
                                        ),
                                        Some(sc) => {
                                            // Append ▲/▼ when this is the active sort column,
                                            // and a ⌕ when a per-column filter is narrowing it.
                                            let arrow = match cur_sort {
                                                Some((c, true)) if c == sc => " ▲",
                                                Some((c, false)) if c == sc => " ▼",
                                                _ => "",
                                            };
                                            let filt = if filtered_cols.contains(&col) {
                                                " ⌕"
                                            } else {
                                                ""
                                            };
                                            // Sense clicks across the whole header cell, not
                                            // just the label glyphs, so anywhere in the column
                                            // header sorts/filters. The label is then painted
                                            // on top (non-interactive) for the text + markers.
                                            let resp = ui.interact(
                                                ui.max_rect(),
                                                ui.id().with(("hdr", col)),
                                                egui::Sense::click_and_drag(),
                                            );
                                            // Painted, not laid out: a label that grew
                                            // by " ▲" widened the unclipped columns. The
                                            // marks sit at the cell's right edge, a column
                                            // gap short of the divider so they never touch
                                            // the next title, and the title truncates short
                                            // of the marks showing (an empty galley is 0
                                            // wide and paints nothing).
                                            let cell = ui.max_rect();
                                            let font = crate::ui::tokens::font::strong(
                                                crate::ui::tokens::font::body().size,
                                            );
                                            let ink = crate::ui::tokens::color::LABEL_2;
                                            let inset = ui.spacing().item_spacing.x;
                                            let marks = ui.painter().layout_no_wrap(
                                                format!("{arrow}{filt}"),
                                                font.clone(),
                                                ink,
                                            );
                                            let title = crate::ui::text::truncated(
                                                ui,
                                                col.label(),
                                                font,
                                                ink,
                                                cell.width() - marks.size().x - inset,
                                                true,
                                            );
                                            let y = cell.center().y - title.size().y / 2.0;
                                            // The title sits where the column's text does.
                                            let free = cell.width() - marks.size().x - title.size().x;
                                            let x = cell.left()
                                                + match col_styles.get(&col).map(|st| st.align) {
                                                    Some(config::ColumnAlign::Center) => free / 2.0,
                                                    // Flush like its cells, short of the marks.
                                                    Some(config::ColumnAlign::Right) if marks.size().x > 0.0 => free - inset,
                                                    Some(config::ColumnAlign::Right) => free,
                                                    _ => 0.0,
                                                }
                                                .max(0.0);
                                            ui.painter().galley(
                                                egui::pos2(x, y),
                                                title,
                                                ink,
                                            );
                                            ui.painter().galley(
                                                egui::pos2(cell.right() - inset - marks.size().x, y),
                                                marks,
                                                ink,
                                            );
                                            if resp.hovered() {
                                                ui.ctx().set_cursor_icon(
                                                    egui::CursorIcon::PointingHand,
                                                );
                                            }
                                            // Single click sorts; double click opens the
                                            // filter search bar for this column.
                                            if resp.clicked() {
                                                header_clicked = Some(sc);
                                            }
                                            if resp.double_clicked() {
                                                open_col_filter = Some((
                                                    col,
                                                    ui.ctx()
                                                        .pointer_interact_pos()
                                                        .unwrap_or_else(|| resp.rect.left_bottom()),
                                                ));
                                            }
                                            resp
                                        }
                                    }
                                };
                                // The Quality header is self-documenting: hovering it
                                // shows the chip legend (what clean / ~320? / lossy / ltd
                                // mean) plus how to act on it.
                                let resp = if col == TableColumn::Quality {
                                    resp.on_hover_note_ui(|ui| {
                                        quality_legend_ui(ui);
                                        ui.add_space(4.0);
                                        ui.label(
                                        crate::ui::hover::note(
                                            "Click to sort worst-first · double-click to filter",
                                        )
                                        .weak(),
                                    );
                                    })
                                } else {
                                    resp
                                };
                                header_cells.push((col, ui.max_rect()));
                                if resp.dragged() || resp.drag_stopped() {
                                    header_drag = Some((col, resp.drag_stopped()));
                                }
                                if resp.secondary_clicked() {
                                    open_col_menu = Some((
                                        ui.ctx()
                                            .pointer_interact_pos()
                                            .unwrap_or_else(|| resp.rect.left_bottom()),
                                        col,
                                    ));
                                }
                            });
                        }
                    })
                    .body(|mut body| {
                        if self.config.zebra_fill {
                            crate::ui::blank_stripes(&mut body, ROW_H, self.rows.len());
                        }
                        body.rows(ROW_H, self.rows.len(), |mut row| {
                            let idx = row.index();
                            let r = &self.rows[idx];
                            // Harmonic cue: a key that mixes with the playing
                            // song's (Camelot same / relative / ±1) lights its Key
                            // cell green, so the next track can be picked by
                            // colour while the current one plays.
                            // Vinyl mode asks the same of the key the row lands
                            // on once a turntable beatmatches it to the playing
                            // tempo, from the two tagged BPMs.
                            let vinyl = match (playing_camelot, playing_bpm, r.camelot, r.bpm_val) {
                                (Some(a), Some(a_bpm), Some(b), Some(b_bpm))
                                    if vinyl_mode && playing != Some(r.id) =>
                                {
                                    b.vinyl_compatible_with(b_bpm, a, a_bpm)
                                }
                                _ => None,
                            };
                            let mixes = if vinyl_mode {
                                vinyl.is_some()
                            } else {
                                matches!(
                                    (playing_camelot, r.camelot),
                                    (Some(a), Some(b)) if a.compatible_with(b)
                                ) && playing != Some(r.id)
                            };
                            // Every member of the multi-selection gets the highlighted row
                            // background. The primary row (the one the inspector shows)
                            // is not set apart by weight: bold text ran wider and widened
                            // the unclipped columns on every click.
                            let is_sel = self.selection.contains(&r.id);
                            row.set_selected(is_sel);

                            // Plain drag = in-app egui drag (drop onto a sidebar playlist);
                            // ⌥-drag = native macOS drag-out to rekordbox/Finder. Decided
                            // up front from the live modifier so the two never both fire.
                            // What a drag from this row carries: the whole selection (in
                            // visible order) when this row is part of it, else just this row.
                            let drag_ids: Vec<Id> = if is_sel {
                                selected_ordered.clone()
                            } else {
                                vec![r.id]
                            };
                            // A drag carries these ids as an egui payload, set once
                            // at drag start: it lives until the release (or Esc,
                            // which egui handles), serves the sidebar and reorder
                            // drops inside the window, and `update` turns it into
                            // the native file drag-out on ⌥ or at the window edge.
                            // Device rows drag as their own payload type: droppable
                            // on the Library source tab (copy to library), invisible
                            // to playlist targets that need catalog ids.
                            let set_payload = |ids: Vec<Id>| {
                                if is_usb {
                                    egui::DragAndDrop::set_payload(&ctx_clone, DraggedUsbTracks(ids));
                                } else {
                                    egui::DragAndDrop::set_payload(&ctx_clone, DraggedTracks(ids));
                                }
                            };

                            let mut clicked = false;
                            let mut dbl = false;
                            let mut drag = false;

                            // Playlist order gutter: a tiny 1-based row number, drawn
                            // first so it sits at the far left.
                            // Always emit the leading gutter cell to reserve its width;
                            // the 1-based row number is only drawn in playlist views,
                            // so the library gutter stays blank.
                            row.col(|ui| {
                                if draw_index {
                                    let r = ui.max_rect();
                                    ui.painter().text(
                                        egui::pos2(r.left(), r.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        format!("{}", idx + 1),
                                        crate::ui::tokens::font::footnote(),
                                        ui.visuals().weak_text_color(),
                                    );
                                }
                            });
                            // Draw each visible column in the user's chosen order. Each
                            // `row.col` closure is created and consumed within its own
                            // loop iteration, so they share the row's click/drag state
                            // without overlapping mutable borrows.
                            for &col in &order {
                                if col == TableColumn::Cover {
                                    // Cover cell (click + drag like the rest of the row).
                                    row.col(|ui| {
                                        let has_any_cover = r.has_cover || r.has_external_cover;
                                        let tex = match self.cover_cache.get(&r.id) {
                                            Some(ThumbState::Ready(Some(handle))) => {
                                                Some(handle.clone())
                                            }
                                            _ => None,
                                        };
                                        // Centre the thumbnail (or its placeholder)
                                        // horizontally and vertically within the fixed
                                        // cover column so it sits squarely in the cell.
                                        let resp = ui
                                            .with_layout(
                                                egui::Layout::centered_and_justified(
                                                    egui::Direction::LeftToRight,
                                                ),
                                                |ui| match tex {
                                                    Some(handle) => ui.add(
                                                        egui::Image::new(&handle)
                                                            .rounding(if col_styles.get(&col).is_some_and(|st| st.round_cover) {
                                                                crate::ui::tokens::radius::XS
                                                            } else {
                                                                0.0
                                                            })
                                                            .fit_to_exact_size(egui::vec2(
                                                                COVER_PX, COVER_PX,
                                                            ))
                                                            .sense(egui::Sense::click_and_drag()),
                                                    ),
                                                    None => {
                                                        if !self.cover_cache.contains_key(&r.id)
                                                            && has_any_cover
                                                        {
                                                            needs_cover_load.push(r.id);
                                                        }
                                                        let (rect, resp) = ui.allocate_exact_size(
                                                            egui::vec2(COVER_PX, COVER_PX),
                                                            egui::Sense::click_and_drag(),
                                                        );
                                                        ui.painter().rect_filled(
                                                            rect,
                                                            egui::Rounding::same(crate::ui::tokens::radius::XS),
                                                            egui::Color32::from_gray(40),
                                                        );
                                                        if has_any_cover {
                                                            ui.painter().text(
                                                                rect.center(),
                                                                egui::Align2::CENTER_CENTER,
                                                                "…",
                                                                egui::FontId::proportional(14.0),
                                                                egui::Color32::from_gray(120),
                                                            );
                                                        }
                                                        resp
                                                    }
                                                },
                                            )
                                            .inner;
                                        // Discogs match mark: a small check in the cover's
                                        // bottom-right corner when this track has a fetched
                                        // Discogs release. The artwork *is* the release, so the
                                        // match belongs on it — and a corner mark costs no column
                                        // width and leaves every other cell's layout untouched.
                                        //
                                        // A check rather than a dot: a filled dot is the shape
                                        // interfaces use for *unfinished* things (unsaved work, an
                                        // unread item, a build still running), so it read as
                                        // something demanding attention rather than a state
                                        // already settled. A tick says "done" and nothing else.
                                        // It sits on a dark disc because a bare stroke is
                                        // illegible over a pale or busy sleeve.
                                        // Suppressed while the play overlay is up: on a 24px
                                        // cover the centred disc and a corner badge can't both
                                        // fit, and the transport is what the pointer came for.
                                        // The state is unchanged either way, so nothing is lost
                                        // by yielding the space for as long as the disc is there.
                                        let play_overlay = audio_enabled
                                            && (ui.rect_contains_pointer(resp.rect)
                                                || matches!(
                                                    preview_state(r.id),
                                                    PlayState::Loading | PlayState::Playing
                                                ));
                                        let matched = track_releases.get(&r.id).copied();
                                        if let (Some(rid), false) = (matched, play_overlay) {
                                            let c = resp.rect.right_bottom()
                                                + egui::vec2(
                                                    -DISCOGS_TICK_INSET,
                                                    -DISCOGS_TICK_INSET,
                                                );
                                            ui.painter().circle_filled(
                                                c,
                                                DISCOGS_TICK_R + DISCOGS_TICK_PAD,
                                                egui::Color32::from_black_alpha(190),
                                            );
                                            crate::ui::icon::check(
                                                ui.painter(),
                                                c,
                                                crate::ui::tokens::color::GREEN,
                                                DISCOGS_TICK_R,
                                                1.3,
                                            );
                                            // Hover note scoped to the dot rather than the whole
                                            // cover: the cover is a click/drag/preview target and
                                            // shouldn't grow a tooltip, and an unmatched row has
                                            // nothing to say here at all. `hover` only — the
                                            // interact takes no clicks, so the row's own drag and
                                            // double-click still see the pointer.
                                            let hit = egui::Rect::from_center_size(
                                                c,
                                                egui::vec2(9.0, 9.0),
                                            );
                                            ui.interact(
                                                hit,
                                                egui::Id::new(("discogs-tick", r.id)),
                                                egui::Sense::hover(),
                                            )
                                            .on_hover_note(format!(
                                                "Matched to Discogs release {rid}"
                                            ));
                                        }
                                        // Play overlay: a play/pause disc centred on the cover.
                                        // Clicking it loads the track into the bottom now-playing
                                        // bar (or pauses it if it's already current). Kept hidden
                                        // so the artwork is unobstructed, and only revealed while
                                        // the pointer is over this cover or while this track is
                                        // loading/playing (so the pause control stays reachable).
                                        let mut over_play_btn = false;
                                        let state = preview_state(r.id);
                                        let active = matches!(
                                            state,
                                            PlayState::Loading | PlayState::Playing
                                        );
                                        let hovering_cover = ui.rect_contains_pointer(resp.rect);
                                        if audio_enabled && (hovering_cover || active) {
                                            let center = resp.rect.center();
                                            let btn = egui::Rect::from_center_size(
                                                center,
                                                egui::vec2(18.0, 18.0),
                                            );
                                            let pb = ui.interact(
                                                btn,
                                                egui::Id::new(("preview-btn", r.id)),
                                                egui::Sense::click(),
                                            );
                                            over_play_btn = pb.hovered();
                                            let (alpha, glyph, glyph_col) = match state {
                                                PlayState::Idle => (
                                                    if pb.hovered() { 215 } else { 150 },
                                                    "▶",
                                                    egui::Color32::WHITE,
                                                ),
                                                PlayState::Loading => {
                                                    (220, "…", egui::Color32::WHITE)
                                                }
                                                PlayState::Playing => (
                                                    220,
                                                    "■",
                                                    crate::ui::tokens::color::PLAY,
                                                ),
                                            };
                                            ui.painter().circle_filled(
                                                center,
                                                9.0,
                                                egui::Color32::from_black_alpha(alpha),
                                            );
                                            ui.painter().text(
                                                center,
                                                egui::Align2::CENTER_CENTER,
                                                glyph,
                                                egui::FontId::proportional(10.0),
                                                glyph_col,
                                            );
                                            if pb.hovered() {
                                                ui.ctx().set_cursor_icon(
                                                    egui::CursorIcon::PointingHand,
                                                );
                                            }
                                            if pb.clicked() {
                                                preview_request =
                                                    Some((r.id, r.source_path.clone()));
                                            }
                                        }

                                        if resp.clicked() {
                                            clicked = true;
                                        }
                                        // Don't let a double-click on the play disc open the
                                        // convert modal — that's a preview start/stop, not a row
                                        // action. Likewise a drag begun on the play disc isn't a
                                        // row drag-out.
                                        if resp.double_clicked() && !over_play_btn {
                                            dbl = true;
                                        }
                                        if resp.drag_started() && !over_play_btn {
                                            drag = true;
                                            set_payload(drag_ids.clone());
                                        }
                                    });
                                    continue;
                                }
                                // Data columns. Key and Quality render their own coloured
                                // chips; the rest are plain labels (`text` is unused for the
                                // chip columns, which read straight from `r`).
                                let text: &str = match col {
                                    TableColumn::Artist => &r.artist,
                                    TableColumn::Title => &r.title,
                                    TableColumn::Album => &r.album,
                                    TableColumn::Genre => &r.genre,
                                    TableColumn::Duration => &r.duration,
                                    TableColumn::Bpm => &r.bpm,
                                    TableColumn::Key => &r.key,
                                    TableColumn::Format => format_label(r.format),
                                    TableColumn::Bitrate => &r.bitrate,
                                    TableColumn::Notes => &r.notes,
                                    TableColumn::Tags => &r.tags,
                                    TableColumn::Added => &r.added,
                                    _ => "",
                                };
                                let style = col_styles.get(&col);
                                // A restyled BPM or Added column words its value its own way.
                                let reworded = style.and_then(|st| r.reworded(col, st));
                                let text = reworded.as_deref().unwrap_or(text);
                                let cell_font = |ui: &egui::Ui| {
                                    style.map_or_else(|| egui::TextStyle::Body.resolve(ui.style()), |st| st.font())
                                };
                                row.col(|ui| {
                                    // The Key column's text takes its Camelot colour so
                                    // harmonically-related keys read at a glance; while
                                    // a song plays, a key that mixes with it fills its
                                    // cell bright green instead. Every other column is
                                    // a plain (non-interactive) label.
                                    if col == TableColumn::Key {
                                        if let Some(cam) = r.camelot {
                                            let rect = ui.max_rect();
                                            let fg = if mixes {
                                                let bg = crate::ui::tokens::color::GREEN;
                                                ui.painter().rect_filled(rect, 0.0, bg);
                                                chip_text_color(bg)
                                            } else if let Some(st) = style.filter(|st| st.plain_key) {
                                                st.ink().unwrap_or(crate::ui::tokens::color::LABEL)
                                            } else {
                                                camelot_color(cam)
                                            };
                                            ui.painter().text(
                                                rect.center(),
                                                egui::Align2::CENTER_CENTER,
                                                text,
                                                cell_font(ui),
                                                fg,
                                            );
                                            // A vinyl match was computed through a
                                            // pitch shift; the wave in the corner
                                            // says so. Set in the icon face: Inter
                                            // shadows Phosphor's codepoints.
                                            if vinyl.is_some() {
                                                ui.painter().text(
                                                    rect.right_bottom() - egui::vec2(2.0, 1.0),
                                                    egui::Align2::RIGHT_BOTTOM,
                                                    crate::ui::phosphor_icons::named(
                                                        crate::ui::phosphor_icons::app::WAVE_SINE,
                                                    ),
                                                    crate::ui::tokens::font::icon(
                                                        crate::ui::tokens::font::caption().size,
                                                    ),
                                                    fg,
                                                );
                                            }
                                        } else {
                                            ui.add(egui::Label::new(
                                                egui::RichText::new(text).weak(),
                                            ));
                                        }
                                    } else if col == TableColumn::Quality {
                                        // Quality: fill the whole cell with the
                                        // transcode-check colour (green lossless → red
                                        // likely-lossy) and centre the verdict inside it,
                                        // the same solid colour-block treatment as the Key
                                        // column. "—" until analyzed.
                                        if let Some(v) = r.quality {
                                            let (label, bg) = quality_chip(v);
                                            let fg = chip_text_color(bg);
                                            let rect = ui.max_rect();
                                            ui.painter().rect_filled(rect, 0.0, bg);
                                            ui.painter().text(
                                                rect.center(),
                                                egui::Align2::CENTER_CENTER,
                                                label,
                                                cell_font(ui),
                                                fg,
                                            );
                                        } else {
                                            ui.add(egui::Label::new(
                                                egui::RichText::new("—").weak(),
                                            ));
                                        }
                                    } else if col == TableColumn::Waveform {
                                        // Inline colored waveform, painted to fill the
                                        // cell. No playhead here (that's the player bar),
                                        // so every bar is full brightness. The column
                                        // spec leaves clipping off so the flush-left
                                        // stretch below can paint across the gutter.
                                        let mut rect = ui.max_rect();
                                        if waveform_flush_left {
                                            rect.min.x -= index_w + ui.spacing().item_spacing.x;
                                        }
                                        if r.waveform.is_empty() {
                                            // Unanalyzed: a faint baseline, not an empty cell.
                                            let y = rect.center().y;
                                            ui.painter().line_segment(
                                                [
                                                    egui::pos2(rect.left() + 2.0, y),
                                                    egui::pos2(rect.right() - 2.0, y),
                                                ],
                                                egui::Stroke::new(
                                                    1.0,
                                                    egui::Color32::from_gray(55),
                                                ),
                                            );
                                        } else {
                                            let inset = rect.shrink2(egui::vec2(2.0, 3.0));
                                            crate::player::draw_waveform(
                                                ui.painter(),
                                                inset,
                                                r.id,
                                                &r.waveform,
                                                &r.waveform_bands,
                                                &waveform_style,
                                                None,
                                                (0.0, 1.0),
                                            );
                                        }
                                    } else {
                                        styled_label(ui, text, style);
                                    }
                                    // …then sense the *entire* cell rect, not just the
                                    // glyphs. Grabbing anywhere in the cell — including the
                                    // empty space after short text — now starts a click or
                                    // drag instead of falling through to the scroll area.
                                    let mut resp = ui.interact(
                                        ui.max_rect(),
                                        ui.id().with(("cell-drag", r.id, col)),
                                        egui::Sense::click_and_drag(),
                                    );
                                    // Quality cell: explain the verdict on hover (cutoff +
                                    // estimated lossy source), or prompt to analyze.
                                    if col == TableColumn::Quality {
                                        resp = resp.on_hover_note(quality_tooltip(r));
                                    }
                                    // Key cell in vinyl mode: the shift behind the green.
                                    if let (TableColumn::Key, Some(v)) = (col, vinyl) {
                                        resp = resp.on_hover_note(match v.semitones {
                                            0 => format!("{:+.1}% vs. the playing deck · same key", v.pitch_pct),
                                            n => format!("{:+.1}% vs. the playing deck · {n:+} st", v.pitch_pct),
                                        });
                                    }
                                    if resp.clicked() {
                                        clicked = true;
                                    }
                                    if resp.double_clicked() {
                                        dbl = true;
                                    }
                                    if resp.drag_started() {
                                        drag = true;
                                        set_payload(drag_ids.clone());
                                    }
                                    // Right-click menu. Attached to each text cell's
                                    // interactive response (which senses secondary clicks);
                                    // the row's union response only senses hover, so it can't
                                    // carry the menu. Acts on the whole selection when this
                                    // row is part of it, else just this row (the same payload
                                    // a drag carries, already computed as `drag_ids`).
                                    crate::ui::menu::context(&resp, |ui| {
                                        let title = if drag_ids.len() > 1 {
                                            format!("{} tracks", drag_ids.len())
                                        } else {
                                            short(&r.title, "Untitled").to_string()
                                        };
                                        crate::ui::menu::text(ui, egui::RichText::new(title).strong());
                                        if drag_ids.len() == 1 && !r.artist.is_empty() {
                                            crate::ui::menu::text(ui, egui::RichText::new(&r.artist).weak());
                                        }
                                        ui.separator();
                                        if audio_enabled && ui.button("Preview").clicked() {
                                            menu_action = Some(TrackMenuAction::Preview(
                                                r.id,
                                                r.source_path.clone(),
                                            ));
                                            ui.close_menu();
                                        }
                                        // Device rows: only the path-based actions apply —
                                        // everything below this branch edits the catalog,
                                        // which these tracks aren't in.
                                        if is_usb {
                                            let add_label = if drag_ids.len() > 1 {
                                                format!("＋  Add {} to Library", drag_ids.len())
                                            } else {
                                                "＋  Add to Library".to_string()
                                            };
                                            if ui
                                                .button(add_label)
                                                .on_hover_note(
                                                    "Copy the files into your library \
                                                     folder and import them",
                                                )
                                                .clicked()
                                            {
                                                menu_action = Some(TrackMenuAction::AddToLibrary(
                                                    drag_ids.clone(),
                                                ));
                                                ui.close_menu();
                                            }
                                            if menu_usb_rekordbox
                                                && ui
                                                    .button("Convert for older players")
                                                    .on_hover_note(
                                                        "Re-encode to AIFF on the device if a \
                                                         CDJ-2000-era player can't play it",
                                                    )
                                                    .clicked()
                                            {
                                                menu_action = Some(TrackMenuAction::ConvertForPlayers(
                                                    drag_ids.clone(),
                                                ));
                                                ui.close_menu();
                                            }
                                            ui.separator();
                                            if ui.button("Reveal in Finder").clicked() {
                                                menu_action =
                                                    Some(TrackMenuAction::RevealInFinder(
                                                        r.source_path.clone(),
                                                    ));
                                                ui.close_menu();
                                            }
                                            if ui.button("Copy file path").clicked() {
                                                menu_action = Some(TrackMenuAction::CopyPath(
                                                    r.source_path.display().to_string(),
                                                ));
                                                ui.close_menu();
                                            }
                                            let slsk_label = if drag_ids.len() > 1 {
                                                format!("Copy {} as text", drag_ids.len())
                                            } else {
                                                "Copy as text".to_string()
                                            };
                                            if ui
                                                .button(slsk_label)
                                                .on_hover_note(soulseek_query(&r.artist, &r.title))
                                                .clicked()
                                            {
                                                menu_action =
                                                    Some(TrackMenuAction::CopyForSoulseek(
                                                        drag_ids.clone(),
                                                    ));
                                                ui.close_menu();
                                            }
                                            ui.separator();
                                            if let Some(pid) = menu_usb_playlist {
                                                if ui.button("Remove from playlist").clicked() {
                                                    menu_action =
                                                        Some(TrackMenuAction::RemoveFromUsbPlaylist(
                                                            pid,
                                                            drag_ids.clone(),
                                                        ));
                                                    ui.close_menu();
                                                }
                                            }
                                            // Off the stick for good: files, rows,
                                            // analysis and playlist entries. Red and
                                            // gated behind a confirm, like the
                                            // catalog's delete.
                                            let n = drag_ids.len();
                                            let label = if n == 1 {
                                                "Delete from device".to_string()
                                            } else {
                                                format!("Delete {n} from device")
                                            };
                                            if ui
                                                .button(
                                                    egui::RichText::new(label)
                                                        .color(crate::ui::tokens::color::NEGATIVE),
                                                )
                                                .on_hover_note(
                                                    "Remove the files from the device and \
                                                     from every playlist on it",
                                                )
                                                .clicked()
                                            {
                                                menu_action = Some(TrackMenuAction::DeleteFromDevice(
                                                    drag_ids.clone(),
                                                ));
                                                ui.close_menu();
                                            }
                                            return;
                                        }
                                        // One Convert item: with several rows
                                        // selected it converts them all and says
                                        // how many, the way Analyze does below.
                                        // Offering the single track beside the
                                        // batch was two ways to say the same
                                        // thing.
                                        let convert_label = if drag_ids.len() > 1 {
                                            format!("Convert {} selected…", drag_ids.len())
                                        } else {
                                            "Convert…".to_string()
                                        };
                                        if ui.button(convert_label).clicked() {
                                            menu_action = if drag_ids.len() > 1 {
                                                Some(TrackMenuAction::ConvertSelected(
                                                    drag_ids.clone(),
                                                ))
                                            } else {
                                                Some(TrackMenuAction::Convert(r.id))
                                            };
                                            ui.close_menu();
                                        }
                                        let analyze_label = if drag_ids.len() > 1 {
                                            format!("Analyze {} selected", drag_ids.len())
                                        } else {
                                            "Analyze".to_string()
                                        };
                                        if ui.button(analyze_label).clicked() {
                                            menu_action =
                                                Some(TrackMenuAction::Analyze(drag_ids.clone()));
                                            ui.close_menu();
                                        }
                                        crate::ui::menu::menu_button(ui, "Add to playlist", |ui| {
                                            if menu_playlists.is_empty() {
                                                crate::ui::menu::text(
                                                    ui,
                                                    egui::RichText::new("No playlists yet")
                                                        .weak()
                                                        .italics(),
                                                );
                                            }
                                            for (pid, name) in &menu_playlists {
                                                if ui.button(name).clicked() {
                                                    menu_action =
                                                        Some(TrackMenuAction::AddToPlaylist(
                                                            *pid,
                                                            drag_ids.clone(),
                                                        ));
                                                    ui.close_menu();
                                                }
                                            }
                                        });
                                        // Tags ▸: a check per tag, on when every
                                        // song the menu acts on carries it.
                                        let tagged: Vec<Id> = {
                                            let own = [crate::crates::track_song_key(&r.artist, &r.title, track_releases.get(&r.id).copied())];
                                            let keys: &[String] = if is_sel { &selected_keys } else { &own };
                                            let mut common: Option<Vec<Id>> = None;
                                            for k in keys {
                                                let ids = song_tags.get(k).map(Vec::as_slice).unwrap_or(&[]);
                                                common = Some(match common {
                                                    None => ids.to_vec(),
                                                    Some(c) => c.into_iter().filter(|i| ids.contains(i)).collect(),
                                                });
                                            }
                                            common.unwrap_or_default()
                                        };
                                        if let Some((tag, on)) = crate::crates::tag_menu(ui, menu_sets, &tagged, menu_db) {
                                            menu_action = Some(TrackMenuAction::SetTag(tag, on, drag_ids.clone()));
                                        }
                                        // Export to <stick>: the same items a
                                        // playlist's sidebar menu offers, for
                                        // these rows alone.
                                        if let Some(dest) =
                                            crate::sidebar::export_menu_items(ui, menu_volumes, true)
                                        {
                                            menu_action = Some(TrackMenuAction::ExportTo(
                                                drag_ids.clone(),
                                                dest,
                                            ));
                                        }
                                        if let Some(pid) = menu_playlist_view {
                                            ui.separator();
                                            if ui.button("Remove from playlist").clicked() {
                                                menu_action =
                                                    Some(TrackMenuAction::RemoveFromPlaylist(
                                                        pid,
                                                        drag_ids.clone(),
                                                    ));
                                                ui.close_menu();
                                            }
                                            if menu_unfiltered {
                                                if ui.button("Move to top").clicked() {
                                                    menu_action = Some(TrackMenuAction::MoveToTop(
                                                        pid,
                                                        drag_ids.clone(),
                                                    ));
                                                    ui.close_menu();
                                                }
                                                if ui.button("Move to bottom").clicked() {
                                                    menu_action =
                                                        Some(TrackMenuAction::MoveToBottom(
                                                            pid,
                                                            drag_ids.clone(),
                                                        ));
                                                    ui.close_menu();
                                                }
                                            }
                                        }
                                        ui.separator();
                                        if ui.button("Reveal in Finder").clicked() {
                                            menu_action = Some(TrackMenuAction::RevealInFinder(
                                                r.source_path.clone(),
                                            ));
                                            ui.close_menu();
                                        }
                                        if ui.button("Copy file path").clicked() {
                                            menu_action = Some(TrackMenuAction::CopyPath(
                                                r.source_path.display().to_string(),
                                            ));
                                            ui.close_menu();
                                        }
                                        // Copy "Artist – Title" (one line per selected
                                        // track) for pasting straight into a Soulseek
                                        // search box. Acts on the whole selection when
                                        // this row is part of it.
                                        let slsk_label = if drag_ids.len() > 1 {
                                            format!("Copy {} as text", drag_ids.len())
                                        } else {
                                            "Copy as text".to_string()
                                        };
                                        if ui
                                            .button(slsk_label)
                                            .on_hover_note(soulseek_query(&r.artist, &r.title))
                                            .clicked()
                                        {
                                            menu_action = Some(TrackMenuAction::CopyForSoulseek(
                                                drag_ids.clone(),
                                            ));
                                            ui.close_menu();
                                        }
                                        ui.separator();
                                        // The record sheet, in the app: tracklist,
                                        // which positions are in the catalog, and
                                        // whether it's on a shelf. Only when this
                                        // track has a matched release, since there
                                        // is nothing to open otherwise.
                                        if track_releases.contains_key(&r.id)
                                            && ui
                                                .button("View release")
                                                .on_hover_note("Show this record's tracklist")
                                                .clicked()
                                        {
                                            menu_action = Some(TrackMenuAction::ViewRelease(r.id));
                                            ui.close_menu();
                                        }
                                        // Open the track's release/album on Discogs in
                                        // the default browser. Deep-links to the exact
                                        // release when one was fetched; otherwise the
                                        // dispatcher falls back to a Discogs search
                                        // seeded with this artist + album/title.
                                        if ui
                                            .button("View on Discogs ↗")
                                            .on_hover_note(
                                                "Open this track's release on discogs.com",
                                            )
                                            .clicked()
                                        {
                                            menu_action = Some(TrackMenuAction::OpenDiscogs(
                                                r.id,
                                                discogs_search_query(&r.artist, &r.album, &r.title),
                                            ));
                                            ui.close_menu();
                                        }
                                        // One entry for the whole Discogs match:
                                        // find a release, or — once every target
                                        // track already has one — say so and keep
                                        // the re-pick behind the ↻ on its right
                                        // edge. Replaces the old trio of "Edit
                                        // release…" / "Fetch artwork" / "Fetch
                                        // song release details", which all opened
                                        // the same picker.
                                        let matched = drag_ids
                                            .iter()
                                            .filter(|id| track_releases.contains_key(id))
                                            .count();
                                        if discogs_release_item(ui, drag_ids.len(), matched) {
                                            menu_action = Some(TrackMenuAction::FetchRelease(
                                                drag_ids.clone(),
                                            ));
                                            ui.close_menu();
                                        }
                                        // Take the match off again: the release
                                        // link, its cover and the fields it
                                        // filled. Only the matched tracks go.
                                        if matched > 0 {
                                            let label = if drag_ids.len() > 1 {
                                                format!("Remove Discogs match ({matched})")
                                            } else {
                                                "Remove Discogs match".to_string()
                                            };
                                            if ui
                                                .button(label)
                                                .on_hover_note(
                                                    "Unlink the release, drop its cover and \
                                                     put the fields it filled back",
                                                )
                                                .clicked()
                                            {
                                                menu_action = Some(TrackMenuAction::RemoveMatch(
                                                    drag_ids
                                                        .iter()
                                                        .copied()
                                                        .filter(|id| track_releases.contains_key(id))
                                                        .collect(),
                                                ));
                                                ui.close_menu();
                                            }
                                        }
                                        // Wantlist the release behind the selection —
                                        // "I have the file, now I want the record".
                                        // Only the tracks with a fetched release can
                                        // go, and several tracks off one record
                                        // collapse to a single want.
                                        // Where each selected track's record
                                        // already sits. Asked per *track*, not
                                        // per release id: most of the library
                                        // was never Discogs-fetched, and those
                                        // tracks still match a record you own by
                                        // album/artist (same matching as the
                                        // grid's "in catalog" badge).
                                        let owned = drag_ids
                                            .iter()
                                            .filter(|id| vinyl_owned_tracks.contains(id))
                                            .count();
                                        let wanted = drag_ids
                                            .iter()
                                            .filter(|id| {
                                                !vinyl_owned_tracks.contains(id)
                                                    && vinyl_wanted_tracks.contains(id)
                                            })
                                            .count();
                                        let held = owned + wanted;
                                        // Only tracks in neither list are worth
                                        // wanting, and only those with a release
                                        // id can actually be addressed on
                                        // Discogs. Several tracks off one record
                                        // collapse to a single want.
                                        let addable: Vec<Id> = drag_ids
                                            .iter()
                                            .copied()
                                            .filter(|id| {
                                                !vinyl_owned_tracks.contains(id)
                                                    && !vinyl_wanted_tracks.contains(id)
                                            })
                                            .collect();
                                        let mut want: Vec<u64> = addable
                                            .iter()
                                            .filter_map(|id| track_releases.get(id).copied())
                                            .collect();
                                        want.sort_unstable();
                                        want.dedup();
                                        // The rest were never Discogs-matched, so
                                        // there's no release id to want yet. Rather
                                        // than dead-ending on "run Find Discogs
                                        // release first", the entry runs that match
                                        // itself and wants whatever it settles on.
                                        let unmatched: Vec<Id> = addable
                                            .iter()
                                            .copied()
                                            .filter(|id| !track_releases.contains_key(id))
                                            .collect();
                                        // Three states: nothing Discogs can act
                                        // on, everything already yours (checked
                                        // + darkened, naming the list), or
                                        // something left to add.
                                        let nothing_addressable =
                                            held == 0 && want.is_empty() && unmatched.is_empty();
                                        let (want_label, want_tip) = if nothing_addressable {
                                            (
                                                "Add to Discogs wantlist".to_string(),
                                                "Nothing here can be wanted on Discogs."
                                                    .to_string(),
                                            )
                                        } else if want.is_empty() && !unmatched.is_empty() {
                                            // Nothing matched yet: the entry still
                                            // works, it just runs the release match
                                            // first and wants the result.
                                            let label = match unmatched.len() {
                                                1 => "Add to Discogs wantlist".to_string(),
                                                n => format!("Add to Discogs wantlist ({n})"),
                                            };
                                            (
                                                label,
                                                "Finds the Discogs release first, then \
                                                 wants it."
                                                    .to_string(),
                                            )
                                        } else if want.is_empty() {
                                            let (label, tip) = match (owned, wanted) {
                                                (0, _) => (
                                                    "In your wantlist",
                                                    "Already on your Discogs wantlist",
                                                ),
                                                (_, 0) => (
                                                    "In your collection",
                                                    "You already own this on Discogs",
                                                ),
                                                _ => (
                                                    "Already in your collection and wantlist",
                                                    "Every record here is already yours",
                                                ),
                                            };
                                            (label.to_string(), tip.to_string())
                                        } else {
                                            let n = want.len() + unmatched.len();
                                            let label = match n {
                                                1 => "Add to Discogs wantlist".to_string(),
                                                n => {
                                                    format!(
                                                        "Add to Discogs wantlist ({n} releases)"
                                                    )
                                                }
                                            };
                                            // With a mixed selection, say what's
                                            // being skipped so the count adds up,
                                            // and warn when a match runs first.
                                            let mut tip = if held > 0 {
                                                format!(
                                                    "Want these records on Discogs. \
                                                     {held} already yours, skipped."
                                                )
                                            } else {
                                                "Want these records on Discogs".to_string()
                                            };
                                            if !unmatched.is_empty() {
                                                tip.push_str(" Finds the missing releases first.");
                                            }
                                            (label, tip)
                                        };
                                        if ui
                                            .add_enabled(
                                                !nothing_addressable,
                                                egui::Button::new(want_label),
                                            )
                                            .on_hover_note(want_tip.clone())
                                            .on_disabled_hover_note(
                                                want_tip,
                                            )
                                            .clicked()
                                        {
                                            // Name the *release* in the status
                                            // line — that's what gets wanted, not
                                            // the track that pointed at it.
                                            let named = if r.album.trim().is_empty() {
                                                short(&r.title, "this release")
                                            } else {
                                                short(&r.album, "this release")
                                            };
                                            menu_action = Some(TrackMenuAction::AddToWantlist {
                                                release_ids: want,
                                                fetch_first: unmatched,
                                                label: named.to_string(),
                                            });
                                            ui.close_menu();
                                        }
                                        ui.separator();
                                        // Permanently drop the tracks from the catalog.
                                        // Destructive (removes them from every playlist and
                                        // the analysis cache) but never touches the source
                                        // files, so it's red and gated behind a confirm.
                                        let n = drag_ids.len();
                                        let label = if n == 1 {
                                            "Delete from catalog".to_string()
                                        } else {
                                            format!("Delete {n} from catalog")
                                        };
                                        if ui
                                            .button(
                                                egui::RichText::new(label)
                                                    .color(crate::ui::tokens::color::NEGATIVE),
                                            )
                                            .on_hover_note(
                                                "Remove from the catalog and all playlists. \
                                             Files on disk are kept.",
                                            )
                                            .clicked()
                                        {
                                            menu_action = Some(TrackMenuAction::DeleteFromCatalog(
                                                drag_ids.clone(),
                                            ));
                                            ui.close_menu();
                                        }
                                    });
                                });
                            }
                            // Record the whole row's screen rect (union of its cells)
                            // for the dropped-cover hit-test after the table.
                            let row_rect = row.response().rect;
                            row_rects.push((r.id, row_rect));
                            // The same rect is this row's vertical band for the
                            // reorder hit-test. (A cell's own rect won't do: `col`
                            // returns the used rect, which for the painted-only
                            // gutter is a point at the row's middle, so the
                            // insertion line cut through the row.)
                            if reorderable {
                                row_spans.push((idx, row_rect.top(), row_rect.bottom()));
                            }

                            // A plain click resolves to a (modifier-aware) selection after
                            // the table. A drag takes priority and is handled via the DnD
                            // payload set above — egui suppresses `clicked()` once a drag
                            // passes the threshold, so the two are mutually exclusive in
                            // practice. The same drag drops onto a playlist (in-window) or,
                            // once it leaves the window, becomes the native drag-out.
                            if !drag && clicked {
                                clicked_id = Some(r.id);
                            }
                            if dbl {
                                clicked_id = Some(r.id);
                                if is_usb {
                                    // Device rows: double-click previews the file.
                                    preview_request = Some((r.id, r.source_path.clone()));
                                } else {
                                    // Library rows: whatever Settings says a
                                    // double-click does, in any combination.
                                    if dbl_plays {
                                        preview_request = Some((r.id, r.source_path.clone()));
                                    }
                                    if dbl_inspects {
                                        open_inspector = true;
                                    }
                                    if dbl_releases {
                                        menu_action = Some(TrackMenuAction::ViewRelease(r.id));
                                    }
                                }
                            }
                        });
                    })
            });
        self.table_scroll
            .insert(self.view.clone(), scroll_out.inner.state.offset.y);
        self.table_scroll_view = Some(self.view.clone());

        // Publish this frame's visible row rects for the dropped-cover hit-test,
        // and the table's viewport as the Finder-drop landing zone.
        self.row_screen_rects = row_rects;
        self.table_screen_rect = Some(scroll_out.inner_rect);
        ui.data_mut(|d| {
            d.insert_temp(overflow_id, scroll_out.content_size.x - scroll_out.inner_rect.width())
        });

        // egui_extras claims a band ten points wide down every column border,
        // from the header to the table's floor, and shows the resize cursor
        // anywhere in it. Crossing a row then flipped the cursor at every
        // border, and the band lies over the edges of the cover thumbs. The
        // border stays draggable from the body; only the header, where a
        // column is resized on purpose, says so with the cursor.
        let header_bottom = scroll_out.inner_rect.top() + HEADER_H;
        let in_body = ctx_clone
            .pointer_hover_pos()
            .is_some_and(|p| scroll_out.inner_rect.contains(p) && p.y > header_bottom);
        if in_body
            && ctx_clone.output(|o| o.cursor_icon) == egui::CursorIcon::ResizeColumn
            && !ctx_clone.input(|i| i.pointer.any_down())
        {
            ctx_clone.set_cursor_icon(egui::CursorIcon::Default);
        }

        // Reconcile the columns' rendered widths with the saved set. egui_extras
        // owns the live width (so a drag updates smoothly within the session under
        // a single shared id); we mirror it into `self.column_widths` and persist
        // to config so the widths are shared across every view and survive
        // rebuilds — where egui's own layout-keyed memory would reset. The flush
        // is deferred until the drag ends (pointer up) so one resize writes the
        // TOML once, not every frame.
        for (col, w) in observed_widths {
            // A column sitting at its cap is being held there by the window's right
            // edge, not by the user. Keep the wider saved width so narrowing the
            // window (or opening a panel) doesn't permanently shrink the layout —
            // it comes back at full width once there's room again.
            let at_cap = column_caps.get(&col).is_some_and(|cap| {
                w >= cap - 0.5 && self.column_widths.get(&col).is_some_and(|prev| *prev > w)
            });
            if at_cap {
                continue;
            }
            // A width the squeeze gave is the viewport's doing, not the
            // user's; one they changed under the squeeze is theirs, and held
            // against it from here on.
            if let Some(&(_, q)) = given.iter().find(|(c, _)| *c == col) {
                if (q - w).abs() <= 0.5 {
                    continue;
                }
                held.push(col);
            }
            let changed = self
                .column_widths
                .get(&col)
                .map_or(true, |prev| (prev - w).abs() > 0.5);
            if changed {
                self.column_widths.insert(col, w);
                self.column_widths_dirty = true;
            }
        }
        ui.data_mut(|d| d.insert_temp(squeeze_id, (given, held)));
        if self.column_widths_dirty && !ctx_clone.input(|i| i.pointer.any_down()) {
            self.save_column_widths();
            self.column_widths_dirty = false;
        }

        // Clicking the empty space below the rows clears the selection, so clicking
        // away from the songs deselects them. Row rects span the full table width,
        // so "not on any row" means the click landed in the blank area beneath the
        // last row. We skip clicks the header, a row, a drag, or a context menu
        // already owns this frame.
        if clicked_id.is_none()
            && menu_action.is_none()
            && !ctx_clone.is_context_menu_open()
            && (!self.selection.is_empty() || self.selected.is_some())
            && ctx_clone.input(|i| i.pointer.primary_clicked())
        {
            let viewport = scroll_out.inner_rect;
            if let Some(p) = ctx_clone.pointer_interact_pos() {
                let below_header = p.y > viewport.top() + 22.0;
                let on_row = self
                    .row_screen_rects
                    .iter()
                    .any(|(_, rect)| rect.contains(p));
                if viewport.contains(p) && below_header && !on_row {
                    self.clear_selection();
                }
            }
        }
        // Escape also clears the selection so the perma-highlight goes away.
        // Skipped while a text field has focus (Escape there cancels the edit) or
        // while a popup/modal is up (it handles its own Escape).
        if (!self.selection.is_empty() || self.selected.is_some())
            && !crate::ui::field::wants_keyboard_input(&ctx_clone)
            && !self.escape_consumed_elsewhere()
            && !crate::ui::escape::pending(&ctx_clone)
            && ctx_clone.input(|i| i.key_pressed(egui::Key::Escape))
        {
            self.clear_selection();
        }

        // Drag-to-reorder within a playlist: while an in-app track drag hovers the
        // table, paint an insertion line at the nearest row gap and, on release,
        // rewrite the playlist order with the dragged tracks moved to that slot.
        // Only active when the visible rows are the playlist in stored order
        // (`reorderable`), so the slot index maps straight to a playlist position.
        let mut reorder_drop: Option<(Id, Vec<Id>, usize)> = None;
        if reorderable {
            if let (Some(pid), Some(payload)) = (
                playlist_pid,
                egui::DragAndDrop::payload::<DraggedTracks>(&ctx_clone),
            ) {
                let table_rect = scroll_out.inner_rect;
                if let Some(ptr) = ctx_clone.pointer_interact_pos() {
                    if table_rect.x_range().contains(ptr.x) && !row_spans.is_empty() {
                        // Insertion slot = the first visible row whose vertical
                        // midpoint sits below the cursor; past the last row → append.
                        let mut target = row_spans.last().map_or(0, |&(i, _, _)| i + 1);
                        let mut line_y = row_spans.last().map(|&(_, _, b)| b);
                        for &(i, top, bottom) in &row_spans {
                            if ptr.y < (top + bottom) * 0.5 {
                                target = i;
                                line_y = Some(top);
                                break;
                            }
                        }
                        if let Some(y) = line_y {
                            let accent = ui.visuals().selection.bg_fill;
                            let x0 = table_rect.left() + 2.0;
                            let x1 = table_rect.right() - 2.0;
                            let painter = ctx_clone.layer_painter(egui::LayerId::new(
                                egui::Order::Foreground,
                                egui::Id::new("reorder-line"),
                            ));
                            painter.hline(x0..=x1, y, egui::Stroke::new(2.0, accent));
                            painter.circle_filled(egui::pos2(x0 + 1.0, y), 3.5, accent);
                        }
                        if ctx_clone.input(|i| i.pointer.any_released()) {
                            reorder_drop = Some((pid, payload.0.clone(), target));
                        }
                    }
                }
            }
        }
        if let Some((pid, ids, at)) = reorder_drop {
            // Consume the payload so the sidebar's add-to-playlist drop zone can't
            // also act on the same release.
            egui::DragAndDrop::clear_payload(&ctx_clone);
            self.insert_in_playlist(pid, &ids, at);
        }

        // A header dragged sideways moves its column. A line marks the gap it
        // would land in, the first column whose middle is right of the pointer,
        // and glides between gaps; the release drops the column there.
        let line_id = egui::Id::new("col-drag-line");
        match (header_drag, ctx_clone.pointer_interact_pos()) {
            (Some((col, dropped)), Some(p)) => {
                let view = scroll_out.inner_rect;
                let slot = header_cells.iter().position(|(_, r)| p.x < r.center().x);
                // Dividers sit half a column gap outside each cell.
                let half = col_spacing_x / 2.0;
                let target = slot
                    .map_or_else(
                        || header_cells.last().map_or(view.right(), |(_, r)| r.right() + half),
                        |i| header_cells[i].1.left() - half,
                    )
                    .clamp(view.left() + 1.0, view.right() - 1.0);
                let ease = egui::emath::exponential_smooth_factor(
                    0.9,
                    0.08,
                    ctx_clone.input(|i| i.stable_dt),
                );
                let x = ctx_clone.data_mut(|d| {
                    let x = d.get_temp_mut_or(line_id, target);
                    *x += (target - *x) * ease;
                    *x
                });
                if (target - x).abs() > 0.25 {
                    ctx_clone.request_repaint();
                }
                // The same line the playlist's row reorder draws, upright.
                let accent = ui.visuals().selection.bg_fill;
                let painter = ctx_clone
                    .layer_painter(egui::LayerId::new(
                        egui::Order::Foreground,
                        egui::Id::new("reorder-line"),
                    ))
                    .with_clip_rect(view);
                painter.vline(x, view.y_range(), egui::Stroke::new(2.0, accent));
                painter.circle_filled(egui::pos2(x, view.top() + 3.0), 3.5, accent);
                ctx_clone.set_cursor_icon(egui::CursorIcon::Grabbing);
                if dropped
                    && move_column(&mut self.column_order, col, slot.map(|i| header_cells[i].0))
                {
                    self.save_column_layout();
                }
            }
            _ => ctx_clone.data_mut(|d| d.remove::<f32>(line_id)),
        }

        // A clicked column header cycles its sort (asc → desc → off) and re-sorts.
        if let Some(col) = header_clicked {
            self.toggle_sort(col);
        }

        // The Waveform header toggle flips the inline waveform colouring between
        // energy and frequency; persist it so the player bar and next launch match.
        if toggle_waveform_mode {
            self.config.waveform_color_mode = match self.config.waveform_color_mode {
                config::WaveformColorMode::Energy => config::WaveformColorMode::Spectrum,
                config::WaveformColorMode::Spectrum => config::WaveformColorMode::Energy,
            };
            self.save_config();
        }

        // A right-clicked header opens (or re-anchors) the column reorder popup.
        if open_col_menu.is_some() {
            self.column_menu = open_col_menu;
        }
        self.show_column_menu(&ctx_clone);

        // A double-clicked header opens (or re-anchors) that column's filter bar.
        if let Some((col, pos)) = open_col_filter {
            self.col_filter_open = Some(ColFilterPopup {
                col,
                pos,
                focus: true,
            });
        }
        self.show_col_filter_popup(&ctx_clone);

        // Hand the visible rows' missing covers to a worker thread. No per-frame
        // cap is needed — only on-screen rows enqueue, and the disk read + decode
        // run off the UI thread, so even flinging the scrollbar stays smooth.
        // USB rows go to their own loader (the catalog one can't serve tracks
        // that aren't in the catalog), but on the same terms: off the UI thread.
        for id in needs_cover_load {
            if is_usb && usb_track_index(id).is_some() {
                self.request_usb_thumb(id);
            } else {
                self.request_thumb(id);
            }
        }

        // While an in-app row-drag is live, float a "N tracks" chip at the
        // cursor so it's clear something is being carried toward a playlist.
        if let Some(payload) = egui::DragAndDrop::payload::<DraggedTracks>(&ctx_clone) {
            crate::ui::drag_chip(&ctx_clone, util::count(payload.0.len(), "track"));
        }

        if let Some((id, path)) = preview_request {
            self.play_track(id, path);
        }

        // Apply the right-click menu choice. `Convert` feeds the existing
        // `open_convert_for` path below so it opens the same modal a double-click
        // does; everything else mutates the catalog and reloads here.
        match menu_action {
            Some(TrackMenuAction::Preview(id, path)) => self.play_track(id, path),
            Some(TrackMenuAction::Convert(id)) => open_convert_for = Some(id),
            Some(TrackMenuAction::ConvertSelected(ids)) => {
                let (target, bitrate_kbps, out_dir, in_place) = convert_defaults(&self.config);
                self.batch_convert = Some(BatchConvert {
                    ids,
                    target,
                    bitrate_kbps,
                    out_dir,
                    in_place,
                    error: None,
                });
            }
            Some(TrackMenuAction::Analyze(ids)) => {
                self.spawn_analyze_ids(ids, false);
            }
            Some(TrackMenuAction::AddToPlaylist(pid, ids)) => {
                match Catalog::open(&self.db_path).and_then(|c| c.add_tracks(pid, &ids)) {
                    Ok(n) => self.status = format!("Added {} to playlist.", util::count(n, "track")),
                    Err(e) => self.status = format!("Add to playlist failed: {e}"),
                }
                self.reload();
            }
            Some(TrackMenuAction::SetTag(tag, on, ids)) => {
                let specs = self.track_specs(&ids);
                self.set_tag(tag, on, specs);
            }
            Some(TrackMenuAction::ExportTo(ids, dest)) => {
                self.add_to_stick(&ctx_clone, ids, dest, None);
            }
            Some(TrackMenuAction::RemoveFromPlaylist(pid, ids)) => {
                match Catalog::open(&self.db_path).and_then(|c| c.remove_tracks(pid, &ids)) {
                    Ok(n) => self.status = format!("Removed {} from playlist.", util::count(n, "track")),
                    Err(e) => self.status = format!("Remove from playlist failed: {e}"),
                }
                self.reload();
            }
            Some(TrackMenuAction::DeleteFromCatalog(ids)) => {
                self.confirm_delete = Some(ids);
            }
            Some(TrackMenuAction::MoveToTop(pid, ids)) => self.move_in_playlist(pid, &ids, true),
            Some(TrackMenuAction::MoveToBottom(pid, ids)) => {
                self.move_in_playlist(pid, &ids, false)
            }
            Some(TrackMenuAction::AddToLibrary(ids)) => {
                self.usb_add_to_library(ctx_clone.clone(), ids);
            }
            Some(TrackMenuAction::RemoveFromUsbPlaylist(pid, ids)) => {
                self.usb_playlist_tracks_op(pid, ids, |id, rel_paths| {
                    ordnung_rbdb::edit::PlaylistOp::RemoveTracks { id, rel_paths }
                });
            }
            Some(TrackMenuAction::DeleteFromDevice(ids)) => {
                self.confirm_usb_delete = Some(ids);
            }
            Some(TrackMenuAction::ConvertForPlayers(ids)) => {
                if let LibraryView::Usb(vol, _) = self.view.clone() {
                    self.usb_convert_for_players(vol, Some(ids));
                }
            }
            Some(TrackMenuAction::RevealInFinder(path)) => reveal_in_finder(&path),
            Some(TrackMenuAction::CopyPath(path)) => {
                ctx_clone.copy_text(path);
                self.status = "Copied file path to clipboard.".into();
            }
            Some(TrackMenuAction::CopyForSoulseek(ids)) => {
                // Resolve each id back to its visible row so the copy reflects the
                // current (possibly tag-edited) artist/title. Preserve row order.
                let sel: Vec<&TrackRow> =
                    self.rows.iter().filter(|r| ids.contains(&r.id)).collect();
                let lines: Vec<String> = sel
                    .iter()
                    .map(|r| soulseek_query(&r.artist, &r.title))
                    .filter(|q| !q.is_empty())
                    .collect();
                let n = lines.len();
                let text = lines.join("\n");
                // One pasteboard write carries both representations: the audio
                // files (paste in Finder copies them) and the Artist – Title
                // lines (paste in any text box). Off-macOS, fall back to a
                // plain text copy through egui.
                let paths: Vec<&Path> = sel.iter().map(|r| r.source_path.as_path()).collect();
                if crate::macos_pasteboard::copy_files_and_text(&paths, &text) {
                    self.status = if n == 1 {
                        "Copied — paste the file in Finder or the name in a search box.".into()
                    } else {
                        format!(
                            "Copied {n} tracks — paste the files in Finder or the names in a search box."
                        )
                    };
                } else {
                    ctx_clone.copy_text(text);
                    self.status = if n == 1 {
                        "Copied — paste the name in a search box.".into()
                    } else {
                        format!("Copied {n} tracks (one per line).")
                    };
                }
            }
            Some(TrackMenuAction::ViewRelease(id)) => {
                self.open_track_release_sheet(id, &ctx_clone)
            }
            Some(TrackMenuAction::OpenDiscogs(id, query)) => {
                // Prefer the exact release the artwork run picked; fall back to
                // a Discogs search seeded with the track's artist + album/title.
                let release_id = Catalog::open(&self.db_path)
                    .and_then(|c| c.external_release_id(id))
                    .ok()
                    .flatten();
                let url = discogs_url(release_id.as_deref(), &query);
                open_url(&url);
                self.status = format!("Opening Discogs: {url}");
            }
            Some(TrackMenuAction::RemoveMatch(ids)) => {
                let catalog = Catalog::open(&self.db_path);
                let done = ids
                    .iter()
                    .filter(|&&id| catalog.as_ref().is_ok_and(|c| c.remove_release_match(id).is_ok()))
                    .count();
                // The fetched cover is gone; let each track re-decode to its own.
                for id in &ids {
                    self.cover_cache.remove(id);
                    self.cover_full_cache.remove(id);
                    self.cover_inflight.remove(id);
                }
                self.status = if done == ids.len() {
                    format!("Removed the Discogs match from {}.", util::count(done, "track"))
                } else {
                    format!("Removed the Discogs match from {done} of {}.", util::count(ids.len(), "track"))
                };
                self.reload();
            }
            Some(TrackMenuAction::FetchRelease(ids)) => {
                // Always the full match: cover *and* empty fields. The picker is
                // the same either way, and splitting it into a cover-only run
                // only ever meant a second trip through the same window.
                self.spawn_fetch_tracks(ctx_clone.clone(), ids);
            }
            Some(TrackMenuAction::AddToWantlist {
                release_ids,
                fetch_first,
                label,
            }) => {
                if fetch_first.is_empty() {
                    self.spawn_vinyl_edit(
                        ctx_clone.clone(),
                        VinylEdit::Want { release_ids, label },
                    );
                } else {
                    // Some (or all) of the selection was never matched: run the
                    // release picker over those tracks now and want everything —
                    // the already-matched ids plus whatever the picker settles on —
                    // in one edit when the queue drains. Saves the user running
                    // "Find Discogs release" by hand first.
                    self.wantlist_after_fetch = fetch_first.clone();
                    self.wantlist_after_fetch_label = label;
                    self.pending_wantlist_releases = release_ids;
                    // No token or a busy job slot, so the picker never opened
                    // and there's nothing to want later. Drop the pending state
                    // rather than let the next idle frame report a no-op the
                    // user didn't ask for.
                    if !self.spawn_fetch_tracks(ctx_clone.clone(), fetch_first) {
                        self.wantlist_after_fetch.clear();
                        self.wantlist_after_fetch_label.clear();
                        self.pending_wantlist_releases.clear();
                    } else {
                        self.status =
                            "Finding the Discogs release first, then adding to your wantlist…"
                                .into();
                    }
                }
            }
            None => {}
        }

        if let Some(id) = clicked_id {
            let mods = ctx_clone.input(|i| i.modifiers);
            self.apply_click_selection(id, mods);
        }
        if open_inspector && !self.inspector_open {
            self.inspector_open = true;
            // The drawer's state is a preference (see the pull tab), so an
            // open from here is remembered the same way.
            self.config.inspector_open = true;
            let _ = self.config.save();
        }
        if let Some(id) = open_convert_for {
            if let Some(r) = self.rows.iter().find(|r| r.id == id) {
                let (target, bitrate_kbps, out_dir, in_place) = convert_defaults(&self.config);
                self.convert_modal = Some(ConvertModal {
                    track_id: r.id,
                    track_label: format!(
                        "{} — {}",
                        short(&r.artist, "Unknown"),
                        short(&r.title, "Untitled")
                    ),
                    source_path: r.source_path.clone(),
                    source_format: r.format,
                    target,
                    bitrate_kbps,
                    out_dir,
                    in_place,
                    error: None,
                });
            }
        }
    }
}

/// The context menu's single Discogs-release entry, drawn as a split row.
///
/// Unmatched tracks get a plain "Find Discogs release" button covering the whole
/// row. Once every target track already carries a release, the left side turns
/// into a checked, quiet status line ("✓ Discogs release") that is *not*
/// clickable — the state is the point — and the re-pick moves to a ↻ tucked into
/// the row's right edge. That keeps one visible answer to "is this matched?"
/// while leaving the picker one click away.
///
/// `total` is how many tracks the menu is acting on, `matched` how many of those
/// already have a release. Returns true when the picker should open.
fn discogs_release_item(ui: &mut egui::Ui, total: usize, matched: usize) -> bool {
    // Partly-matched selections still have work to do, so they read as the
    // unmatched case with the count of what's left.
    if matched < total {
        let label = match total - matched {
            n if total > 1 => format!("Find Discogs release ({n})"),
            _ => "Find Discogs release".to_string(),
        };
        let tip = if total > 1 {
            "Pick a Discogs release per track: caches the cover and fills \
             empty fields. Edits the catalog, not your files."
        } else {
            "Pick a Discogs release: caches the cover and fills empty \
             fields. Edits the catalog, not your files."
        };
        return ui.button(label).on_hover_note(tip).clicked();
    }

    // Fully matched. Lay the row out by hand so the ↻ can sit in the right
    // edge as its own hit target while the status text fills the rest.
    let label = crate::ui::icon_text_in(
        named(icons::CHECK),
        &if total > 1 { format!("Discogs release ({total})") } else { "Discogs release".to_string() },
        egui::TextStyle::Button.resolve(ui.style()),
        ui.visuals().weak_text_color(),
    )
    .into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Button);
    let height = ui.spacing().interact_size.y;
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    // The refresh sits in a square at the right end, matching the row height so
    // it stays a comfortable target without eating the label.
    let refresh_rect =
        egui::Rect::from_min_max(egui::pos2(rect.right() - height, rect.top()), rect.max);
    let refresh = ui.interact(
        refresh_rect,
        ui.id().with(("discogs-release-refresh", total)),
        egui::Sense::click(),
    );

    let painter = ui.painter();
    if refresh.hovered() {
        painter.rect_filled(
            refresh_rect,
            ui.visuals().widgets.hovered.rounding,
            ui.visuals().widgets.hovered.weak_bg_fill,
        );
    }
    // Checked-and-done reads as settled chrome, the same weak tone the
    // already-in-your-wantlist entry uses.
    painter.galley(
        egui::pos2(rect.left() + ui.spacing().button_padding.x, rect.center().y - label.size().y / 2.0),
        label,
        ui.visuals().weak_text_color(),
    );
    painter.text(
        refresh_rect.center(),
        egui::Align2::CENTER_CENTER,
        "↻",
        egui::TextStyle::Button.resolve(ui.style()),
        if refresh.hovered() {
            ui.visuals().strong_text_color()
        } else {
            ui.visuals().weak_text_color()
        },
    );

    refresh
        .on_hover_note("Re-pick the Discogs release for this track")
        .clicked()
}

/// The Columns popup's grid. Both sides pad their content by `COLUMNS_PAD`
/// top and bottom and head it with a title `COLUMNS_TITLE_H` tall (the close
/// button's own height), so the titles share a line and the buttons a
/// bottom line; the list's title, rows and button share `COLUMNS_INSET`.
const COLUMNS_PAD: f32 = crate::ui::tokens::space::S4;
const COLUMNS_INSET: f32 = crate::ui::tokens::space::S3;
const COLUMNS_TITLE_H: f32 = 24.0;
/// The style pane is a label column and a control column. Every control is
/// `STYLE_CONTROL_W` wide: room for three equal segments of the longest
/// word ("Center") and for seven swatches a row.
const STYLE_LABEL_W: f32 = 92.0;
const STYLE_CONTROL_W: f32 = 196.0;

/// A choice's name at the head of its row in the style pane, centred on a
/// line `h` tall.
fn style_label(ui: &mut egui::Ui, label: &str, h: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(STYLE_LABEL_W, h), egui::Sense::hover());
    ui.painter().text(
        rect.left_center(),
        egui::Align2::LEFT_CENTER,
        label,
        crate::ui::tokens::font::body(),
        crate::ui::tokens::color::LABEL_2,
    );
}

/// One labelled choice in the style pane; the option clicked, if any.
fn style_choice(ui: &mut egui::Ui, label: &str, options: &[&str], current: usize) -> Option<usize> {
    let segs: Vec<_> = options
        .iter()
        .map(|label| crate::ui::button::Segment { icon: "", label, tip: "" })
        .collect();
    let picked = crate::ui::control_row(ui, |ui| {
        ui.horizontal(|ui| {
            style_label(ui, label, crate::ui::control_h(ui));
            crate::ui::button::segmented_fill(ui, Some(current), &segs, STYLE_CONTROL_W)
        })
        .inner
    });
    ui.add_space(crate::ui::tokens::space::S3);
    picked
}

/// The choices that restyle column `col`, edited in place. A text column
/// takes a weight, a size, a place in its cell and an ink; some columns have
/// a choice of their own, and the cover and the waveform have only that.
/// The waveform's shading is the app-wide `wave_mode`, not the column's.
fn column_style_ui(
    ui: &mut egui::Ui,
    col: TableColumn,
    st: &mut config::ColumnStyle,
    wave_mode: &mut config::WaveformColorMode,
) {
    use config::{ColumnAlign, WaveformColorMode};
    let text = !matches!(col, TableColumn::Cover | TableColumn::Waveform);
    // Key and Quality fill their cell and sit centred in it.
    let block = matches!(col, TableColumn::Key | TableColumn::Quality);
    if text {
        if let Some(i) = style_choice(ui, "Weight", &["Regular", "Bold"], usize::from(st.bold)) {
            st.bold = i == 1;
        }
        if let Some(i) = style_choice(ui, "Size", &["S", "M", "L"], (st.size.clamp(-1, 1) + 1) as usize) {
            st.size = i as i8 - 1;
        }
    }
    if text && !block {
        const ALIGNS: [ColumnAlign; 3] = [ColumnAlign::Left, ColumnAlign::Center, ColumnAlign::Right];
        let at = ALIGNS.iter().position(|a| *a == st.align).unwrap_or(0);
        if let Some(i) = style_choice(ui, "Align", &["Left", "Center", "Right"], at) {
            st.align = ALIGNS[i];
        }
    }
    match col {
        TableColumn::Bpm => {
            let at = usize::from(st.decimals.unwrap_or(2).min(2));
            if let Some(i) = style_choice(ui, "Decimals", &["0", "1", "2"], at) {
                st.decimals = (i != 2).then_some(i as u8);
            }
        }
        TableColumn::Key => {
            if let Some(i) = style_choice(ui, "Key colors", &["On", "Off"], usize::from(st.plain_key)) {
                st.plain_key = i == 1;
                // The ink only shows with the key colours off.
                if !st.plain_key {
                    st.color.clear();
                }
            }
        }
        TableColumn::Added => {
            if let Some(i) = style_choice(ui, "Shows", &["Age", "Date"], usize::from(st.exact_date)) {
                st.exact_date = i == 1;
            }
        }
        TableColumn::Cover => {
            if let Some(i) = style_choice(ui, "Corners", &["Square", "Round"], usize::from(st.round_cover)) {
                st.round_cover = i == 1;
            }
        }
        TableColumn::Waveform => {
            let at = usize::from(*wave_mode == WaveformColorMode::Spectrum);
            if let Some(i) = style_choice(ui, "Shading", &["Energy", "Frequency"], at) {
                *wave_mode = [WaveformColorMode::Energy, WaveformColorMode::Spectrum][i];
            }
        }
        _ => {}
    }
    // An ink, where the cell's colour is not already its meaning.
    if text && col != TableColumn::Quality && (col != TableColumn::Key || st.plain_key) {
        // The stock ink, then the rest: two rows of seven under the controls.
        let inks: Vec<(egui::Color32, &str, bool)> =
            std::iter::once((crate::ui::tokens::color::LABEL, "Primary", st.color.is_empty()))
                .chain(config::ColumnStyle::inks().map(|(name, ink)| (ink, name, st.color.eq_ignore_ascii_case(name))))
                .collect();
        ui.horizontal_top(|ui| {
            let row_h = ui.spacing().interact_size.y;
            style_label(ui, "Color", row_h);
            if let Some(i) = crate::ui::swatch::swatch_rows(ui, STYLE_CONTROL_W, 7, &inks) {
                st.color = if i == 0 { String::new() } else { inks[i].1.to_ascii_lowercase() };
            }
        });
    }
}

/// A plain text cell in its column's `style`, or the stock label without one.
fn styled_label(ui: &mut egui::Ui, text: &str, style: Option<&config::ColumnStyle>) {
    let Some(st) = style else {
        ui.add(egui::Label::new(text));
        return;
    };
    let mut rich = egui::RichText::new(text).font(st.font());
    if let Some(ink) = st.ink() {
        rich = rich.color(ink);
    }
    let label = egui::Label::new(rich);
    match st.align {
        config::ColumnAlign::Left => {
            ui.add(label);
        }
        config::ColumnAlign::Center => {
            ui.centered_and_justified(|ui| ui.add(label));
        }
        config::ColumnAlign::Right => {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.add(label));
        }
    }
}

/// Render a track's `added_at` (unix seconds) as a short relative age against
/// `now`, for the Added column — "today", "yesterday", "5d ago", "3w ago",
/// "2mo ago", "1y ago". Coarse on purpose (the exact `added_at` drives sorting);
/// a future or zero timestamp shows "—".
pub(crate) fn fmt_added(added_at: i64, now: i64) -> String {
    const DAY: i64 = 86_400;
    let secs = now - added_at;
    if added_at <= 0 || secs < 0 {
        return "—".into();
    }
    let days = secs / DAY;
    match days {
        0 => "today".into(),
        1 => "yesterday".into(),
        2..=6 => format!("{days}d ago"),
        7..=29 => format!("{}w ago", days / 7),
        30..=364 => format!("{}mo ago", days / 30),
        _ => format!("{}y ago", days / 365),
    }
}

/// The catalog-wide inputs to [`load_rows`] that depend on neither the view
/// nor the search text, kept between reloads so a view switch or a keystroke
/// re-queries only the rows themselves. The analyses are the bulk of it
/// (~31 KB of waveform per track, every track in the catalog), so the rows
/// share those buffers by `Arc` instead of each reload copying them out
/// again. Refilled only when the catalog has changed (see `App::reload`).
pub(crate) struct RowSources {
    /// Set by [`RowSources::invalidate`] when the catalog changed; the next
    /// [`load_rows`] re-reads everything before building rows.
    stale: bool,
    /// The unfiltered Library listing, read once per catalog change. A
    /// search narrows it in memory (see [`load_rows`]) rather than
    /// re-querying and re-decoding the whole table per keystroke.
    library: Option<Vec<Track>>,
    /// The unfiltered listing of the playlist being viewed, keyed by its id
    /// and narrowed the same way. Replaced when the view moves to another
    /// playlist; dropped by [`RowSources::forget_playlist`] after an edit
    /// that changed its membership without a full catalog change.
    playlist: Option<(Id, Vec<Track>)>,
    /// Tracks with a successfully fetched external (Discogs) cover.
    ext_art: HashSet<Id>,
    /// Every track's `added_at` unix timestamp.
    added_at: HashMap<Id, i64>,
    /// Every analyzed track's analysis, envelopes split out for sharing.
    analyses: HashMap<Id, RowAnalysis>,
    /// Envelopes being read off the UI thread, keyed by the stamp each was
    /// requested at; [`RowSources::take_envelopes`] lands them.
    envelopes_rx: Option<mpsc::Receiver<(HashMap<Id, i64>, HashMap<Id, (Vec<u8>, Vec<u8>)>)>>,
    /// The rows built for each unfiltered listing, by view. Building them
    /// (formatting every column, keying every tag) was most of a view
    /// switch, and a switch back to a view shows the rows it had, so they
    /// are kept until the catalog changes; only the Added column, which
    /// reads relative to now, is re-stamped on the way out.
    rows: HashMap<LibraryView, Vec<TrackRow>>,
}

/// One track's analysis as the table needs it: the scalar fields, plus the
/// two envelopes moved out into buffers a row can hold without copying.
struct RowAnalysis {
    analysis: Analysis,
    /// The row's `analyzed_at` when its envelopes were read. Re-analysis
    /// restamps it; nothing else changes the envelopes.
    stamp: i64,
    waveform: Arc<Vec<u8>>,
    waveform_bands: Arc<Vec<u8>>,
}

impl Default for RowSources {
    /// Empty and stale, so the first load reads the catalog.
    fn default() -> Self {
        Self {
            stale: true,
            library: None,
            playlist: None,
            ext_art: HashSet::new(),
            added_at: HashMap::new(),
            analyses: HashMap::new(),
            envelopes_rx: None,
            rows: HashMap::new(),
        }
    }
}

impl RowSources {
    /// Mark everything held here as out of date.
    /// How many tracks the whole library lists, once it has been read.
    pub(crate) fn library_len(&self) -> usize {
        self.library.as_ref().map_or(0, Vec::len)
    }

    pub(crate) fn invalidate(&mut self) {
        self.stale = true;
        self.library = None;
        self.playlist = None;
        self.rows.clear();
    }

    /// Drop the held playlist listing so the next load re-reads it. For
    /// playlist edits that bypass the change probe (see
    /// `App::reload_after_playlist_edit`).
    pub(crate) fn forget_playlist(&mut self) {
        self.playlist = None;
        self.rows.retain(|view, _| !matches!(view, LibraryView::Playlist(_)));
    }

    /// The whole Library, unfiltered, reading it on the first call after a
    /// change.
    fn library_tracks(&mut self, catalog: &Catalog) -> Result<&[Track], String> {
        if self.library.is_none() {
            self.library = Some(catalog.list_tracks(None, 0).map_err(|e| e.to_string())?);
        }
        Ok(self.library.as_deref().unwrap_or_default())
    }

    /// Playlist `id`'s tracks in playlist order, unfiltered, reading them when
    /// the view lands on a different playlist than the one held.
    fn playlist_tracks(&mut self, catalog: &Catalog, id: Id) -> Result<&[Track], String> {
        if self.playlist.as_ref().is_none_or(|(held, _)| *held != id) {
            let tracks = catalog
                .list_playlist_tracks(id, None)
                .map_err(|e| e.to_string())?;
            self.playlist = Some((id, tracks));
        }
        Ok(self.playlist.as_ref().map(|(_, t)| t.as_slice()).unwrap_or_default())
    }

    /// Re-read the catalog-wide inputs from `catalog` if they are stale.
    fn ensure_fresh(&mut self, catalog: &Catalog, db: &Path, ctx: &egui::Context) -> Result<(), String> {
        if !self.stale {
            return Ok(());
        }
        util::mark_early("rows: refreshing sources");
        self.ext_art = catalog
            .external_artwork_ids()
            .map_err(|e| e.to_string())?
            .into_iter()
            .collect();
        util::mark_early("rows: external art ids");
        // `added_at` is catalog bookkeeping (not on `Track`), pulled in one
        // query; `load_rows` formats it relative to now.
        self.added_at = catalog
            .added_at_all()
            .map_err(|e| e.to_string())?
            .into_iter()
            .collect();
        // Every track's analysis in one query rather than one query per row —
        // but only the scalar half. The envelopes (~62 KB per track, tens of
        // megabytes across a library) were what made this refresh cost
        // 30-60 ms after every catalog write, and they only change when a
        // track is re-analyzed, which restamps `analyzed_at`. So each row
        // keeps the buffers it already holds while its stamp is unchanged,
        // and only new or restamped rows fetch theirs.
        util::mark_early("rows: added_at");
        let light = catalog.analyses_light().map_err(|e| e.to_string())?;
        util::mark_early("rows: analyses (light)");
        let mut old = std::mem::take(&mut self.analyses);
        let mut need: Vec<Id> = Vec::new();
        let mut fresh: HashMap<Id, RowAnalysis> = HashMap::with_capacity(light.len());
        for (id, stamp, analysis) in light {
            let (waveform, waveform_bands) = match old.remove(&id) {
                // Empty means a read that hadn't landed yet: ask again.
                Some(prev) if prev.stamp == stamp && !prev.waveform.is_empty() => {
                    (prev.waveform, prev.waveform_bands)
                }
                _ => {
                    need.push(id);
                    (Arc::new(Vec::new()), Arc::new(Vec::new()))
                }
            };
            fresh.insert(
                id,
                RowAnalysis {
                    analysis,
                    stamp,
                    waveform,
                    waveform_bands,
                },
            );
        }
        if !need.is_empty() {
            // Off the UI thread: on a cold launch every row needs its
            // envelopes, ~50 MB of blobs, and reading them held the first
            // frame for most of a second. Rows draw without an inline
            // waveform until they land.
            let stamps: HashMap<Id, i64> = need.iter().map(|id| (*id, fresh[id].stamp)).collect();
            self.envelopes_rx = Some(util::read_off_thread(db, ctx, move |c| {
                c.analysis_envelopes(&need).map(|env| (stamps, env))
            }));
        }
        util::mark_early(&format!(
            "rows: sources refreshed ({} analyses, {} envelopes pending)",
            fresh.len(),
            fresh.values().filter(|a| a.waveform.is_empty()).count()
        ));
        self.analyses = fresh;
        self.stale = false;
        Ok(())
    }

    /// Land envelopes read off-thread into the held analyses and the rows
    /// already built from them. Skips any whose track was re-analyzed since.
    pub(crate) fn take_envelopes(&mut self, rows: &mut [TrackRow]) {
        let Some((stamps, env)) = self.envelopes_rx.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            return;
        };
        self.envelopes_rx = None;
        util::mark(&format!("envelopes landed ({})", env.len()));
        for (id, (waveform, waveform_bands)) in env {
            if let Some(a) = self.analyses.get_mut(&id).filter(|a| stamps.get(&id) == Some(&a.stamp)) {
                a.waveform = Arc::new(waveform);
                a.waveform_bands = Arc::new(waveform_bands);
            }
        }
        // The rows on screen and the ones held for the other views alike.
        let Self { analyses, rows: held, .. } = self;
        for r in rows.iter_mut().chain(held.values_mut().flatten()) {
            if let Some(a) = analyses.get(&r.id) {
                r.waveform = a.waveform.clone();
                r.waveform_bands = a.waveform_bands.clone();
            }
        }
    }
}

/// Load the rows for `view`, re-reading `sources` from the catalog first when
/// it has been invalidated.
pub(crate) fn load_rows(
    db: &Path,
    filter: &str,
    view: &LibraryView,
    sources: &mut RowSources,
    ctx: &egui::Context,
    index: &LibraryIndex,
) -> Result<Vec<TrackRow>, String> {
    let q = if filter.trim().is_empty() {
        None
    } else {
        Some(filter.trim())
    };
    // `added_at` is formatted relative to now so the Added column reads
    // "today / 3d ago".
    let now = unix_now();
    // An unfiltered listing's rows are kept per view (see `RowSources::rows`);
    // a hit touches no catalog at all (a change empties the cache first).
    if q.is_none() {
        if let Some(rows) = sources.rows.get(view) {
            return Ok(rows
                .iter()
                .map(|r| TrackRow {
                    added: fmt_added(r.added_at, now),
                    ..r.clone()
                })
                .collect());
        }
    }
    let catalog = Catalog::open(db).map_err(|e| e.to_string())?;
    if sources.stale {
        util::mark_early("rows: catalog opened");
    }
    sources.ensure_fresh(&catalog, db, ctx)?;
    // The Library and the viewed playlist are held unfiltered and narrowed
    // in memory: a search keystroke used to re-query the catalog and decode
    // the whole listing again, which is why the filter box needed a
    // debounce. `search_matches` is the SQL filter's twin, so both paths
    // find the same rows.
    let tracks = match view {
        LibraryView::Library => Ok(narrow(sources.library_tracks(&catalog)?, q)),
        LibraryView::Playlist(id) => Ok(narrow(sources.playlist_tracks(&catalog, *id)?, q)),
        LibraryView::RecentlyAdded => catalog.list_recently_added(q),
        // A tag's Tracks layout is the library table over the files that
        // carry it (a crate's layouts don't use rows; the listing is small).
        LibraryView::CrateSet(id) => catalog.list_crate_tracks(*id, q, index),
        // The Duplicates, Missing, Vinyl and USB views render from their own
        // caches (`dup_groups` / `missing_list` / `vinyl` / `usb_tracks`), not
        // the flat track table.
        LibraryView::Duplicates
        | LibraryView::Missing
        | LibraryView::Liked
        | LibraryView::Vinyl
        | LibraryView::Usb(..) => Ok(Vec::new()),
    }
    .map_err(|e| e.to_string())?;
    let RowSources {
        ext_art,
        added_at,
        analyses,
        ..
    } = &*sources;
    // The user's tags per song, for the Tags column: the tag sets and
    // which song keys are in them (see `crates`), read once per listing.
    // The tags are keyed on the record a track is matched to (see
    // `crates::track_song_key`), so the links come along.
    let track_release: HashMap<Id, u64> = if tracks.is_empty() {
        HashMap::new()
    } else {
        catalog
            .release_track_links()
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|(rid, tid)| (tid, rid))
            .collect()
    };
    let (tag_sets, tagged): (Vec<CrateSet>, HashMap<String, Vec<Id>>) = if tracks.is_empty() {
        (Vec::new(), HashMap::new())
    } else {
        let sets = catalog.list_crate_sets().map_err(|e| e.to_string())?;
        let mut by_key: HashMap<String, Vec<Id>> = HashMap::new();
        for (tag, key) in catalog
            .crate_memberships(CrateKind::Tag)
            .map_err(|e| e.to_string())?
        {
            by_key.entry(key).or_default().push(tag);
        }
        (sets, by_key)
    };
    let mut rows = Vec::with_capacity(tracks.len());
    for t in tracks {
        let tags = {
            let key = crate::crates::track_song_key(
                t.tags.artist.as_deref().unwrap_or(""),
                t.tags.title.as_deref().unwrap_or(""),
                track_release.get(&t.id).copied(),
            );
            tagged
                .get(&key)
                .map(|ids| crate::crates::tag_words(&tag_sets, ids))
                .unwrap_or_default()
        };
        let cached = analyses.get(&t.id);
        let analysis = cached.map(|c| &c.analysis);
        let bpm_val = analysis.as_ref().and_then(|a| a.bpm);
        let camelot = analysis.as_ref().and_then(|a| a.key).map(|k| k.camelot());
        let key_sort = camelot.map(|c| u16::from(c.number) * 2 + u16::from(c.major));
        let (bpm, key) = match analysis.as_ref() {
            Some(a) => (
                a.bpm
                    .map(|b| format!("{b:.2}"))
                    .unwrap_or_else(|| "—".into()),
                a.key
                    .map(|k| k.camelot().label())
                    .unwrap_or_else(|| "—".into()),
            ),
            None => ("—".into(), "—".into()),
        };
        // Transcode-quality verdict — only meaningful once analyzed at v6+, when
        // the low-pass cutoff was measured. Older cached analyses read "—".
        let quality = analysis
            .as_ref()
            .filter(|a| a.analyzer_version >= 6)
            .map(|a| a.transcode_verdict());
        let quality_cut_hz = analysis.as_ref().and_then(|a| a.lowpass_hz);
        let quality_src = analysis.as_ref().and_then(|a| a.estimated_source_kbps());
        let quality_sort = quality.map(|v| match v {
            TranscodeVerdict::Clean => 0u8,
            TranscodeVerdict::Inconclusive => 1,
            TranscodeVerdict::Suspect => 2,
            TranscodeVerdict::LikelyLossy => 3,
        });
        // Share the cached envelopes — an `Arc` clone, not a copy.
        // Only show waveform data that spans the full track (v13+). Earlier
        // versions covered just the first 150 s, so the renderer — which maps
        // the bar across the whole track — would stretch ~150 s across it and
        // put the wrong section under the playhead. Treat stale data as absent
        // (cells draw flat) until `needs_analysis` re-analyzes to the current
        // version. This also subsumes the old v11 4-byte-stride guard.
        let (waveform, waveform_bands) = match cached {
            Some(c) if c.analysis.analyzer_version >= WAVEFORM_FULLTRACK_VERSION => {
                (Arc::clone(&c.waveform), Arc::clone(&c.waveform_bands))
            }
            _ => (Arc::new(Vec::new()), Arc::new(Vec::new())),
        };
        rows.push(TrackRow {
            bpm,
            key,
            tags,
            added: added_at
                .get(&t.id)
                .map(|&ts| fmt_added(ts, now))
                .unwrap_or_default(),
            added_at: added_at.get(&t.id).copied().unwrap_or(0),
            waveform,
            waveform_bands,
            has_cover: t.tags.has_cover,
            has_external_cover: ext_art.contains(&t.id),
            bpm_val,
            key_sort,
            camelot,
            quality,
            quality_cut_hz,
            quality_src,
            quality_sort,
            ..TrackRow::from_tags(t.id, t.format, t.tags, t.properties.as_ref(), t.source_path)
        });
    }
    // The time-based listing ages out on its own, so only the stable ones
    // are kept.
    if q.is_none()
        && matches!(
            view,
            LibraryView::Library | LibraryView::Playlist(_) | LibraryView::CrateSet(_)
        )
    {
        sources.rows.insert(view.clone(), rows.clone());
    }
    Ok(rows)
}

/// The tracks of `all` passing the free-text search `q`, in their given order.
/// Blank `q` keeps every track. The matcher lives in core beside the SQL
/// filter it mirrors.
fn narrow(all: &[Track], q: Option<&str>) -> Vec<Track> {
    let terms = ordnung_core::catalog::search_terms(q.unwrap_or(""));
    all.iter()
        .filter(|t| ordnung_core::catalog::search_matches(t, &terms))
        .cloned()
        .collect()
}

// --- worker thread bodies (mirror the CLI's command implementations) ---------

/// Colour for a Camelot wheel position. The 12 numbers map evenly around the hue
/// circle so harmonic neighbours (±1 on the wheel) land in adjacent hues; the
/// minor side (A) is shaded a little darker than its relative major (B), the way
/// the inner/outer rings of a Camelot wheel are drawn. Mirrors the key-tag
/// colouring DJs know from Mixed In Key / rekordbox.
pub(crate) fn camelot_color(c: Camelot) -> egui::Color32 {
    let hue = (f32::from(c.number.clamp(1, 12)) - 1.0) / 12.0 * 360.0;
    let (sat, val) = if c.major { (0.60, 0.92) } else { (0.60, 0.74) };
    hsv_to_color32(hue, sat, val)
}

/// A legend for the four transcode-quality chips, rendered as coloured swatches
/// with a one-line meaning each. Shown on hover of the Quality header and in the
/// Quality filter popup so `clean` / `~320?` / `lossy` / `ltd` are self-documenting
/// instead of something you have to learn from per-cell tooltips.
pub(crate) fn quality_legend_ui(ui: &mut egui::Ui) {
    ui.set_max_width(340.0);
    ui.strong("Transcode quality");
    ui.label(
        egui::RichText::new(
            "From the spectral roll-off, which reveals a lossy source \
             upsampled into a bigger container.",
        )
        .small()
        .weak(),
    );
    ui.add_space(4.0);
    let row = |ui: &mut egui::Ui, v: TranscodeVerdict, meaning: &str| {
        let (label, bg) = quality_chip(v);
        ui.horizontal(|ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(format!(" {label} "))
                        .small()
                        .color(chip_text_color(bg))
                        .background_color(bg),
                )
                .selectable(false),
            );
            ui.add(egui::Label::new(egui::RichText::new(meaning).small()).wrap());
        });
    };
    row(ui, TranscodeVerdict::Clean, "Full-band. Looks lossless.");
    row(
        ui,
        TranscodeVerdict::Suspect,
        "Sharp cutoff near 20 kHz. Likely a 320 kbps transcode.",
    );
    row(
        ui,
        TranscodeVerdict::LikelyLossy,
        "Sharp wall well below 20 kHz. Almost certainly from a worse-than-320 \
         lossy source.",
    );
    row(
        ui,
        TranscodeVerdict::Inconclusive,
        "Gentle roll-off. An old or quiet master, not a transcode.",
    );
}

/// Short label + chip colour for a transcode-quality verdict (Quality column).
pub(crate) fn quality_chip(v: TranscodeVerdict) -> (&'static str, egui::Color32) {
    match v {
        // `Clean` (full-band) and `Inconclusive` (band-limited, gentle roll-off)
        // both mean "no transcode signature" — band-limiting is a mastering choice,
        // not a quality flag — so they share one chip. Only Suspect/LikelyLossy flag.
        TranscodeVerdict::Clean | TranscodeVerdict::Inconclusive => {
            ("clean", egui::Color32::from_rgb(70, 130, 80))
        }
        TranscodeVerdict::Suspect => ("~320?", egui::Color32::from_rgb(170, 140, 60)),
        TranscodeVerdict::LikelyLossy => ("lossy", egui::Color32::from_rgb(170, 70, 65)),
    }
}

/// Tooltip explaining a row's Quality cell: the verdict in words, plus the
/// measured cutoff and estimated lossy source when there's a wall to report.
pub(crate) fn quality_tooltip(r: &TrackRow) -> String {
    let Some(v) = r.quality else {
        return "Not checked yet. Run Analyze to scan for lossy transcodes.".into();
    };
    quality_blurb(v, r.quality_cut_hz, r.quality_src)
}

/// The human-readable explanation of a transcode verdict, given its measured
/// cutoff and estimated source bitrate. Shared by the Library "Quality" column
/// tooltip and the Duplicates view's per-copy quality chip.
pub(crate) fn quality_blurb(
    v: TranscodeVerdict,
    cut_hz: Option<f32>,
    src: Option<&'static str>,
) -> String {
    let mut s = match v {
        TranscodeVerdict::Clean | TranscodeVerdict::Inconclusive => {
            "No transcode signature. Looks fine.".to_string()
        }
        TranscodeVerdict::Suspect => {
            "Sharp cutoff near 20 kHz, possibly a 320 kbps transcode".to_string()
        }
        TranscodeVerdict::LikelyLossy => {
            "Brick wall well below Nyquist, almost certainly a lossy transcode".to_string()
        }
    };
    if let Some(hz) = cut_hz {
        s += &format!("\nLow-pass cutoff: {:.1} kHz", hz / 1000.0);
    }
    if matches!(v, TranscodeVerdict::Suspect | TranscodeVerdict::LikelyLossy) {
        if let Some(src) = src {
            s += &format!("\nEstimated source: {src}");
        }
    }
    s
}

/// Black or white text for legibility on `bg`, chosen by its perceived luminance.
pub(crate) fn chip_text_color(bg: egui::Color32) -> egui::Color32 {
    let lum = 0.299 * f32::from(bg.r()) + 0.587 * f32::from(bg.g()) + 0.114 * f32::from(bg.b());
    if lum > 140.0 {
        egui::Color32::from_gray(20)
    } else {
        egui::Color32::from_gray(235)
    }
}

/// HSV (`h` in degrees, `s`/`v` in 0..=1) to an opaque colour.
pub(crate) fn hsv_to_color32(h: f32, s: f32, v: f32) -> egui::Color32 {
    // Plain HSV maths in gamma space, like the table's colours. Not
    // `Hsva::new(..).into()`: that takes linear light and gamma-encodes.
    let [r, g, b] = egui::ecolor::rgb_from_hsv((h / 360.0, s, v));
    egui::Color32::from_rgb(
        (r * 255.0).round() as u8,
        (g * 255.0).round() as u8,
        (b * 255.0).round() as u8,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_column_lands_before_its_target() {
        let [a, b, c, d] = [0, 1, 2, 3].map(|i| TableColumn::DEFAULT_ORDER[i]);
        let moved = |col, before| {
            let mut order = vec![a, b, c, d];
            let changed = move_column(&mut order, col, before);
            (order, changed)
        };
        assert!(moved(a, Some(d)) == (vec![b, c, a, d], true));
        assert!(moved(d, Some(a)) == (vec![d, a, b, c], true));
        assert!(moved(b, None) == (vec![a, c, d, b], true));
        // Dropped on either of its own edges, a column stays put.
        assert!(moved(b, Some(b)) == (vec![a, b, c, d], false));
        assert!(moved(b, Some(c)) == (vec![a, b, c, d], false));
    }
}
