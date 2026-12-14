//! Split out of `main.rs`; part of the GUI `App`.
use crate::ui::phosphor_icons::{app as icons, named};
use super::*;
use crate::ui::choices::{choices, Choice};
use crate::vinyl_sheet::SheetPane;

// `Ordering` from the glob import is the atomic one; the vinyl sort wants the
// comparison enum, so it gets its own name.
use std::cmp::Ordering as CmpOrdering;

/// Flip a comparison when the sort runs descending. Keeps the "missing values
/// last" arms of the vinyl comparators out of the direction logic — only the
/// both-present case is ever reversed.
fn cmp_direction(ord: CmpOrdering, ascending: bool) -> CmpOrdering {
    if ascending {
        ord
    } else {
        ord.reverse()
    }
}

/// The Library Health header: one window, two tabs. Duplicate copies and missing
/// source files are two readings of the same question, so they share a view (and
/// a single sidebar entry) instead of competing for two. Drawn in place of each
/// view's own heading, left of that view's action buttons. Returns the tab the
/// user clicked, if any — the caller owns the switch, since `self` is borrowed
/// by the surrounding layout closure.
fn health_tabs(
    ui: &mut egui::Ui,
    current: &LibraryView,
    dup_count: Option<usize>,
    missing_count: u64,
) -> Option<LibraryView> {
    let mut switch = None;
    let font = crate::ui::tokens::font::strong(crate::ui::tokens::font::headline().size);
    let tab = |ui: &mut egui::Ui, label: egui::WidgetText, active: bool| {
        ui.selectable_label(active, label).clicked()
    };
    let dup_label = crate::ui::icon_text(
        named(icons::COPY),
        &match dup_count {
            Some(n) if n > 0 => format!("Duplicates ({n})"),
            _ => "Duplicates".to_string(),
        },
        font.clone(),
    );
    if tab(ui, dup_label, *current == LibraryView::Duplicates) {
        switch = Some(LibraryView::Duplicates);
    }
    let missing_label = crate::ui::icon_text(
        named(icons::WARNING),
        &if missing_count > 0 { format!("Missing ({missing_count})") } else { "Missing".to_string() },
        font,
    );
    if tab(ui, missing_label, *current == LibraryView::Missing) {
        switch = Some(LibraryView::Missing);
    }
    switch
}

/// A shelf tab's fill and accent underline, and the ink its label or mark
/// takes: top-rounded only, since the bottom edge runs into the content
/// below, which is what makes a tab read as a tab rather than a pill.
fn tab_chrome(ui: &egui::Ui, rect: egui::Rect, resp: &egui::Response, active: bool) -> egui::Color32 {
    use crate::ui::tokens::{color, radius, space};
    let rounding = egui::Rounding {
        nw: radius::SM,
        ne: radius::SM,
        sw: 0.0,
        se: 0.0,
    };
    if active {
        ui.painter().rect_filled(rect, rounding, color::surface_hi());
        // Underlined in the accent, the way a selected browser tab is
        // marked: colour, not just fill, so it's legible at a glance.
        let y = rect.bottom() - 1.0;
        ui.painter().line_segment(
            [
                egui::pos2(rect.left() + space::S2, y),
                egui::pos2(rect.right() - space::S2, y),
            ],
            egui::Stroke::new(2.0, color::accent()),
        );
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, rounding, color::surface());
    }
    // Hover lifts an inactive label toward full contrast, so the tab answers
    // the pointer before it's clicked.
    if active || resp.hovered() {
        color::LABEL
    } else {
        color::LABEL_2
    }
}

/// The vinyl view's shelf tabs: Collection and Wantlist, drawn as browser-style
/// tabs — rounded on top only, the active one filled and underlined in the
/// accent while the inactive one recedes. Every tab is [`crate::ui::control_h`]
/// tall, the height of the search field and buttons on the same row, so the
/// strip sits on the row's centre line rather than a touch above and below it.
/// Both shelves are the same grid of the same records, so stacking them
/// buried the wantlist under a large collection; as tabs, either is one click
/// away. Returns the tab the user clicked, if any; the caller owns the switch.
///
/// `rest` is the least room the row needs right of the strip. When the worded
/// strip would leave less, every tab drops to its mark alone, so a narrow
/// window squeezes the tabs and not the search field into its neighbours.
fn vinyl_tabs(ui: &mut egui::Ui, current: VinylTab, rest: f32) -> Option<VinylTab> {
    use crate::ui::tokens::{color, font, radius, space};

    const LABELS: [&str; 3] = ["Collection", "Wantlist", "Market"];
    let bold_w = |ui: &egui::Ui, label: &str| {
        ui.painter()
            .layout_no_wrap(label.to_string(), font::strong(font::headline().size), color::LABEL)
            .size()
            .x
    };
    // Room for the shelf mark before the words, on the two shelf tabs.
    let mark_room = crate::ui::icon::SHELF_R * 2.0 + space::S2 + 2.0;
    // The map's square, the three worded tabs and the gaps between them.
    let worded = crate::ui::control_h(ui)
        + space::S1
        + LABELS.iter().map(|l| bold_w(ui, l) + space::S4 * 2.0 + space::S1).sum::<f32>()
        + 2.0 * mark_room;
    let icons_only = worded + rest > ui.available_width();

    let tab = |ui: &mut egui::Ui, label: &str, active: bool, tip: &str, mark: Option<VinylList>| -> bool {
        if icons_only {
            // A square like the map's, the mark centred in it. The Market
            // has no shelf mark, so it wears the storefront its sidebar row does.
            let h = crate::ui::control_h(ui);
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(h, h), egui::Sense::click());
            let ink = tab_chrome(ui, rect, &resp, active);
            match mark {
                Some(list) => {
                    crate::ui::icon::shelf(ui.painter(), rect.center(), crate::ui::icon::SHELF_R, ink, true, list)
                }
                None => {
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        named(icons::STOREFRONT),
                        font::icon(font::body().size + 2.0),
                        ink,
                    );
                }
            }
            // The words are gone from the tab, so the note names it.
            return resp.on_hover_note(format!("{label}. {tip}")).clicked();
        }
        let text_font = if active {
            font::strong(font::headline().size)
        } else {
            font::headline()
        };
        // Colour is overridden at paint time (hover lifts an inactive label), so
        // the galley is laid out in a placeholder ink.
        let galley = ui
            .painter()
            .layout_no_wrap(label.to_string(), text_font, color::LABEL);
        // The rect is sized from the bold variant whether or not this tab is
        // active: bold runs a touch wider, and sizing each state from its own
        // galley made the strip (and the search field right of it) shift a few
        // pixels on every tab switch.
        let mark_w = if mark.is_some() { mark_room } else { 0.0 };
        let size = egui::vec2(
            bold_w(ui, label) + mark_w + space::S4 * 2.0,
            crate::ui::control_h(ui),
        );
        let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
        let ink = tab_chrome(ui, rect, &resp, active);
        let text_pos = rect.center() - galley.size() * 0.5 + egui::vec2(mark_w * 0.5, 0.0);
        if let Some(list) = mark {
            let c = egui::pos2(
                text_pos.x - space::S2 - 2.0 - crate::ui::icon::SHELF_R,
                rect.center().y,
            );
            crate::ui::icon::shelf(ui.painter(), c, crate::ui::icon::SHELF_R, ink, true, list);
        }
        ui.painter().galley(text_pos, galley, ink);
        resp.on_hover_note(tip).clicked()
    };

    // Browser tabs abut: no gap between them, so they read as one strip.
    let prev_spacing = ui.spacing().item_spacing.x;
    ui.spacing_mut().item_spacing.x = space::S1;

    let mut clicked = None;
    // The record map, left of the shelves: one square, no label, a painted
    // solar system. Emphasised by its ink rather than its size, so it reads
    // as the map's own door and not as a fourth shelf.
    {
        let h = crate::ui::control_h(ui);
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(h, h), egui::Sense::click());
        let active = current == VinylTab::Graph;
        let rounding = egui::Rounding {
            nw: radius::SM,
            ne: radius::SM,
            sw: 0.0,
            se: 0.0,
        };
        if active {
            ui.painter().rect_filled(rect, rounding, color::surface_hi());
            let y = rect.bottom() - 1.0;
            ui.painter().line_segment(
                [
                    egui::pos2(rect.left() + space::S2, y),
                    egui::pos2(rect.right() - space::S2, y),
                ],
                egui::Stroke::new(2.0, color::accent()),
            );
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, rounding, color::surface());
        }
        let ink = if active {
            color::accent_hover()
        } else if resp.hovered() {
            color::LABEL
        } else {
            color::LABEL_2
        };
        crate::ui::icon::solar(ui.painter(), rect.center(), ink, h * 0.34);
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp
            .on_hover_note("Map of every record you've crossed paths with")
            .clicked()
        {
            clicked = Some(VinylTab::Graph);
        }
    }
    if tab(
        ui,
        LABELS[0],
        current == VinylTab::Shelf(VinylList::Collection),
        "Records you own",
        Some(VinylList::Collection),
    ) {
        clicked = Some(VinylTab::Shelf(VinylList::Collection));
    }
    if tab(
        ui,
        LABELS[1],
        current == VinylTab::Shelf(VinylList::Wantlist),
        "Records you want but don't own yet",
        Some(VinylList::Wantlist),
    ) {
        clicked = Some(VinylTab::Shelf(VinylList::Wantlist));
    }
    // Other people's crates: saved Discogs sellers whose swept inventory
    // can be dug through offline.
    if tab(
        ui,
        LABELS[2],
        current == VinylTab::Sellers,
        "Dig through a Discogs shop's stock",
        None,
    ) {
        clicked = Some(VinylTab::Sellers);
    }
    ui.spacing_mut().item_spacing.x = prev_spacing;
    clicked
}

/// Show a small confirmation dialog. When `pos` is set (the screen point where
/// the user clicked the action), the dialog opens right there so the confirm
/// button lands under the cursor — no swipe across the window. Without a
/// position it falls back to centered.
/// Escape clears `stays`.
fn confirm_window(
    title: &str,
    pos: Option<egui::Pos2>,
    stays: &mut bool,
    ctx: &egui::Context,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let win = crate::ui::window::Window::new(title).dismiss_on_escape(stays);
    let win = match pos {
        // Nudge up-left so the cursor sits inside the dialog body, a short hop
        // from the confirm button row.
        Some(p) => win.at(egui::Align2::LEFT_TOP, p - egui::vec2(28.0, 16.0)),
        None => win,
    };
    win.show(ctx, add_contents);
}

/// One cell of a vinyl grid: everything the cover tile draws, snapshotted from a
/// `VinylRecord` so the render closure never borrows the record lists. Shared by
/// the collection and wantlist sections of the vinyl view.
struct VinylCell {
    /// Cover cache key: which list this belongs to, plus that list's row id.
    key: VinylCoverKey,
    release_id: u64,
    title: String,
    artist: String,
    /// Second caption line, e.g. `1993 · Vinyl, 12"`.
    sub: String,
    has_cover: bool,
    /// Discogs `date_added`, ISO 8601 — which sorts correctly as plain text.
    /// `None` on records cached before Discogs reported one.
    added: Option<String>,
    /// Lowest current marketplace listing, and the currency it's quoted in.
    /// `None` until a sync has priced this record (or when nothing is for sale).
    price: Option<f64>,
    price_currency: Option<String>,
    /// Catalog track ids linked to this release — empty if you don't own a
    /// digital copy. Drives the "in catalog" badge and the jump-to.
    linked: Vec<Id>,
    /// True when this release is *also* in the other Discogs list. Moving it
    /// there would ask Discogs for a second copy (collection adds aren't
    /// idempotent), so the move is shown as already done instead.
    also_in_other: bool,
    /// Your own Discogs note on the item, when you wrote one.
    notes: Option<String>,
}

/// The caption line under a cover, e.g. `1993 · Vinyl, 12"`. Also part of the
/// search haystack, so it's built in one place for both.
pub(crate) fn vinyl_sub(v: &VinylRecord) -> String {
    dots(&[v.year.map(|y| y.to_string()).as_deref(), v.format.as_deref()])
}

/// Does this record match the vinyl view's search box? `query` is already
/// trimmed and lowercased. Every whitespace-separated term must appear somewhere
/// in the artist, title or the year/format caption, so "warp 1993" narrows the
/// way you'd expect rather than only matching that exact phrase. Matching on the
/// record (not the built cell) lets the toolbar count what the grid will show
/// without building every cell.
pub(crate) fn vinyl_matches(v: &VinylRecord, query: &str) -> bool {
    let hay = format!(
        "{} {} {} {}",
        v.artist,
        v.title,
        vinyl_sub(v),
        v.genres.join(" ")
    )
    .to_lowercase();
    query.split_whitespace().all(|term| hay.contains(term))
}

/// How the vinyl grids are ordered. Persisted as a stable key in
/// [`crate::config::Config::vinyl_sort`], so an unknown key from another build
/// falls back to `Artist` (the fixed order the view shipped with) rather than
/// failing to load.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum VinylSort {
    /// Discogs `date_added` — when the record joined the collection/wantlist.
    #[serde(rename = "added")]
    Added,
    /// Lowest current marketplace listing (see `Client::marketplace_price`).
    #[serde(rename = "price")]
    Price,
    /// Artist, then title. The catalog's own ordering.
    #[serde(rename = "artist", other)]
    Artist,
}

impl VinylSort {
    fn label(self) -> &'static str {
        match self {
            VinylSort::Added => "Date added",
            VinylSort::Price => "Price",
            VinylSort::Artist => "Artist",
        }
    }

    /// Direction labels for this field, `(ascending, descending)` — "oldest
    /// first" says more than "ascending" when the field is a date.
    fn direction_labels(self) -> (&'static str, &'static str) {
        match self {
            VinylSort::Added => ("Oldest first", "Newest first"),
            VinylSort::Price => ("Cheapest first", "Most expensive first"),
            VinylSort::Artist => ("A → Z", "Z → A"),
        }
    }
}

/// Order one grid's cells in place. `cells` arrives in catalog order (artist,
/// then title), which is what `Artist` sorts by — so that case only has to
/// decide whether to reverse. Ties fall back to artist so the layout is stable
/// between frames (dates repeat; prices repeat more).
fn sort_vinyl_cells(cells: &mut [VinylCell], sort: VinylSort, ascending: bool) {
    match sort {
        VinylSort::Artist => {
            if !ascending {
                cells.reverse();
            }
        }
        VinylSort::Added => cells.sort_by(|a, b| {
            let ord = match (&a.added, &b.added) {
                (Some(x), Some(y)) => cmp_direction(x.cmp(y), ascending),
                (Some(_), None) => CmpOrdering::Less,
                (None, Some(_)) => CmpOrdering::Greater,
                (None, None) => CmpOrdering::Equal,
            };
            ord.then_with(|| a.artist.cmp(&b.artist))
        }),
        VinylSort::Price => cells.sort_by(|a, b| {
            let ord = match (a.price, b.price) {
                // Prices are finite (`marketplace_price` rejects anything
                // non-positive), so a total order is safe here.
                (Some(x), Some(y)) => {
                    cmp_direction(x.partial_cmp(&y).unwrap_or(CmpOrdering::Equal), ascending)
                }
                (Some(_), None) => CmpOrdering::Less,
                (None, Some(_)) => CmpOrdering::Greater,
                (None, None) => CmpOrdering::Equal,
            };
            ord.then_with(|| a.artist.cmp(&b.artist))
        }),
    }
}

/// The "In your catalog" chip on a record you own `n` digital tracks of,
/// in the grid's corner or beside the list row's price. True when clicked
/// (the caller jumps to those tracks).
fn catalog_badge(
    ui: &egui::Ui,
    rect: egui::Rect,
    resp: egui::Response,
    hovered: bool,
    n: usize,
) -> bool {
    let bg = if hovered {
        crate::ui::tokens::color::PLAY_HOVER
    } else {
        crate::ui::tokens::color::PLAY
    };
    ui.painter().rect_filled(rect, egui::Rounding::same(crate::ui::tokens::radius::SM), bg);
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        named(icons::MUSIC_NOTE),
        crate::ui::tokens::font::icon(14.0),
        egui::Color32::from_gray(20),
    );
    let tip = if n > 1 {
        format!("In your catalog ({n} tracks). Click to show.")
    } else {
        "In your catalog. Click to show.".to_string()
    };
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_note(tip)
        .clicked()
}

/// Your own Discogs note on a record: a small bubble in the grid's corner or
/// beside the list row's badge, with the note itself as its hover note.
fn note_bubble(ui: &egui::Ui, rect: egui::Rect, resp: egui::Response, note: &str) {
    let rounding = egui::Rounding::same(crate::ui::tokens::radius::SM);
    ui.painter().rect_filled(rect, rounding, egui::Color32::from_gray(40));
    ui.painter().rect_stroke(
        rect,
        rounding,
        egui::Stroke::new(1.0, egui::Color32::from_gray(120)),
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        crate::ui::phosphor_icons::named(crate::ui::phosphor_icons::app::CHAT_TEARDROP_TEXT),
        crate::ui::tokens::font::icon(14.0),
        egui::Color32::from_gray(230),
    );
    resp.on_hover_note_now(note);
}

/// Render a marketplace price the way the grid shows it: symbol for the
/// currencies a record collection actually turns up, else the bare code.
/// `decimals` is for the tooltip, where there's room for the exact figure.
pub(crate) fn format_price(value: f64, currency: Option<&str>, decimals: bool) -> String {
    let code = currency.unwrap_or("").trim().to_uppercase();
    let symbol = match code.as_str() {
        "USD" | "CAD" | "AUD" | "NZD" => "$",
        "EUR" => "€",
        "GBP" => "£",
        "JPY" => "¥",
        _ => "",
    };
    let amount = if decimals {
        format!("{value:.2}")
    } else {
        format!("{}", value.round() as i64)
    };
    if symbol.is_empty() {
        if code.is_empty() {
            amount
        } else {
            format!("{amount} {code}")
        }
    } else {
        format!("{symbol}{amount}")
    }
}

/// What a click or right-click in the vinyl grid asked for. Returned from the
/// render closure and applied by the caller, once the borrows the grid holds on
/// the record lists are released. Edits name their record by cache key
/// (`list` + `instance_id`) rather than carrying it, so the caller resolves it
/// against the live lists.
enum VinylGridAction {
    /// Show the catalog tracks linked to this release: the release title (to
    /// narrow the library by album) and the track ids to select.
    Goto(String, Vec<Id>),
    /// Move this record to the other Discogs list.
    Move(VinylCoverKey),
    /// Drop this record from the list it's in.
    Remove(VinylCoverKey),
    /// Open this record's sheet — its tracklist and everything that can play it.
    Open(VinylCoverKey),
    /// Open the sheet *and* start the record from its first playable track.
    Play(VinylCoverKey),
    /// The pointer is resting on this record: warm its detail so whatever
    /// the click turns out to be opens without a request. Only reported when
    /// nothing was clicked.
    Warm(u64),
    /// Start a dig from this record — see [`crate::dig`].
    Dig(VinylCoverKey),
    /// List every other pressing of this record, to swap one in — see
    /// [`crate::versions`].
    Versions(VinylCoverKey),
    /// Open the label page — the record's imprint, front to back. See
    /// [`crate::label_page`].
    Label(VinylCoverKey),
}

/// The right-click menu for one shelf record, shared by the cover wall and the
/// list rows so both layouts offer the same moves.
fn vinyl_cell_menu(
    ui: &mut egui::Ui,
    c: &VinylCell,
    release_url: &str,
    action: &mut Option<VinylGridAction>,
) {
    let (list, _) = c.key;
    crate::ui::menu::text(ui, egui::RichText::new(&c.title).strong());
    crate::ui::menu::text(ui, egui::RichText::new(&c.artist).weak());
    ui.separator();
    if ui
        .button("Open on Discogs ↗")
        .on_hover_note("Open this release on discogs.com")
        .clicked()
    {
        open_url(release_url);
        ui.close_menu();
    }
    if ui
        .button("Dig from here")
        .on_hover_note("Walk the collection from this record, by artist or label")
        .clicked()
    {
        *action = Some(VinylGridAction::Dig(c.key));
        ui.close_menu();
    }
    // Which pressing you hold is the collector's question, and the answer often
    // is "the wrong one". This lists the siblings and swaps one in.
    if ui
        .button("See other versions")
        .on_hover_note("Other versions of this record, to swap one in")
        .clicked()
    {
        *action = Some(VinylGridAction::Versions(c.key));
        ui.close_menu();
    }
    if ui
        .button("Browse the label")
        .on_hover_note("All releases on this label")
        .clicked()
    {
        *action = Some(VinylGridAction::Label(c.key));
        ui.close_menu();
    }
    ui.separator();
    let (move_label, move_tip, remove_label) = match list {
        VinylList::Collection => (
            "Move to wantlist",
            "Give up this copy on Discogs and want it instead",
            "Remove from collection",
        ),
        VinylList::Wantlist => (
            "Move to collection",
            "Mark this record as owned on Discogs",
            "Remove from wantlist",
        ),
    };
    // Already in both lists: the move has nothing to do, and running it would
    // ask Discogs for a duplicate copy. Say where it already is instead.
    let (move_label, move_tip) = if c.also_in_other {
        match list {
            VinylList::Collection => (
                "Already in your wantlist",
                "This record is in both lists on Discogs",
            ),
            VinylList::Wantlist => (
                "Already in your collection",
                "You already own this on Discogs",
            ),
        }
    } else {
        (move_label, move_tip)
    };
    if ui
        .add_enabled(!c.also_in_other, egui::Button::new(move_label))
        .on_hover_note(move_tip)
        .on_disabled_hover_note(move_tip)
        .clicked()
    {
        *action = Some(VinylGridAction::Move(c.key));
        ui.close_menu();
    }
    if ui
        .button(remove_label)
        .on_hover_note("Delete it from this Discogs list")
        .clicked()
    {
        *action = Some(VinylGridAction::Remove(c.key));
        ui.close_menu();
    }
}

impl App {
    /// Recount tracks with a missing source file (drives the toolbar's relocate
    /// button). Kept out of `reload` so filter keystrokes don't stat the whole
    /// catalog; called after jobs and on Refresh, when file existence can change.
    /// In the Missing view `reload` has just stat'ed every file and filled the
    /// same labels, and every caller reloads first, so this skips a second pass.
    pub(crate) fn recount_missing(&mut self) {
        if self.view == LibraryView::Missing {
            return;
        }
        // Stat'ing every source file is ~0.1 s on an iCloud library, so it
        // runs off the UI thread; `poll_missing` lands it. A newer count
        // replaces one still running.
        let db = self.db_path.clone();
        self.missing_rx = Some(util::spawn_oneshot(&self.egui_ctx, move || {
            Catalog::open(&db)
                .and_then(|c| c.missing_track_labels())
                .unwrap_or_default()
        }));
    }

    pub(crate) fn poll_missing(&mut self) {
        let Some(labels) = self.missing_rx.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            return;
        };
        self.missing_rx = None;
        util::mark(&format!("missing-file stat landed ({})", labels.len()));
        self.missing_count = labels.len() as u64;
        self.missing_labels = labels;
    }

    /// Where the user is right now, as the history records it.
    pub(crate) fn here(&self) -> Place {
        let sheet = self.vinyl_sheet.as_ref().map(|s| {
            let run = self.browse_panel.as_ref().filter(|_| s.pane == SheetPane::Run);
            SheetPlace {
                release_id: s.release_id,
                pane: s.pane,
                run: run.map(|p| (p.thread, p.name.clone())),
                run_id: run.map_or(0, |p| p.id),
                key: s.key,
                artist: s.artist.clone(),
                title: s.title.clone(),
                sub: s.sub.clone(),
                cover_url: s.cover_url.clone(),
            }
        });
        Place { view: self.view.clone(), tab: self.vinyl_tab, sheet }
    }

    /// Notice that the place changed since the last frame (the view, the
    /// vinyl tab, the record sheet or its pane), from the sidebar, the
    /// search box, a run's row, a shortcut or anything else, and keep the
    /// place left behind for the back arrow. Once per frame, from `update`.
    pub(crate) fn record_history(&mut self) {
        let here = self.here();
        if here != self.history_at {
            if self.history_replace > 0 {
                // A redirect on the heels of a step (see `history_replace`).
                self.history_at = here;
            } else {
                self.history_fwd.clear();
                self.history_back.push(std::mem::replace(&mut self.history_at, here));
                if self.history_back.len() > 50 {
                    self.history_back.remove(0);
                }
            }
        }
        self.history_replace = self.history_replace.saturating_sub(1);
    }

    /// Back or forward one place, as a browser does: the place left goes on
    /// the other stack. Nothing to go to, nothing happens.
    pub(crate) fn history_go(&mut self, back: bool, ctx: &egui::Context) {
        let (from, to) = if back {
            (&mut self.history_fwd, &mut self.history_back)
        } else {
            (&mut self.history_back, &mut self.history_fwd)
        };
        let Some(place) = to.pop() else {
            return;
        };
        from.push(self.history_at.clone());
        self.history_at = place.clone();
        self.history_replace = 2;
        self.go_to(place, ctx);
    }

    /// Put the app at `place`: the view and tab, then the record sheet over
    /// them, reopened or closed as the place says, on the pane and the run
    /// it showed. Reopening goes the way the record was first opened: by
    /// its shelf key when it had one, else as a bare release.
    fn go_to(&mut self, place: Place, ctx: &egui::Context) {
        let prev_view = std::mem::replace(&mut self.view, place.view);
        self.vinyl_tab = place.tab;
        if self.view != prev_view {
            self.view_changed(prev_view);
        }
        let Some(sp) = place.sheet else {
            // As the sheet's own close does: a run shown on it goes too.
            if let Some(pane) = self.vinyl_sheet.as_ref().map(|s| s.pane) {
                self.stop_sheet_video();
                if pane == SheetPane::Run {
                    self.browse_panel = None;
                }
                self.vinyl_sheet = None;
            }
            return;
        };
        let open = |sheet: &Option<VinylSheet>| sheet.as_ref().is_some_and(|s| s.release_id == sp.release_id);
        if !open(&self.vinyl_sheet) {
            if let Some(key) = sp.key {
                self.open_vinyl_sheet(key, ctx);
            }
        }
        if !open(&self.vinyl_sheet) {
            self.open_release_sheet(sp.release_id, sp.artist, sp.title, sp.sub, sp.cover_url, ctx);
        }
        if let Some(s) = self.vinyl_sheet.as_mut() {
            s.hidden = false;
            s.pane = sp.pane;
        }
        if let Some((thread, name)) = sp.run.filter(|_| sp.pane == SheetPane::Run) {
            let same = self
                .browse_panel
                .as_ref()
                .is_some_and(|p| p.thread == thread && p.name == name);
            if !same {
                match thread {
                    discogs::BrowseThread::Artist => self.open_run_page(thread, sp.run_id, name),
                    discogs::BrowseThread::Label => self.open_label_page(sp.release_id, Some(name)),
                }
            }
        }
    }

    /// What follows a change of `view`, whoever made it: the sidebar's
    /// selection or the history arrows.
    pub(crate) fn view_changed(&mut self, prev_view: LibraryView) {
        // The open icon-and-colour picker follows the playlist the
        // sidebar selects, instead of staying on the one it was opened for.
        if let (LibraryView::Playlist(id), Some(ed)) = (&self.view, self.look_editor.as_mut()) {
            ed.id = *id;
        }
        // A record sheet belongs to the Vinyl section. Leaving that section
        // closes it rather than leaving it stranded over the Library. A
        // sheet whose video is rolling hides instead, and the record
        // follows the listener as the bar at the window's bottom (see
        // `draw_record_bar`), so the sound on air always has a face.
        let rolling = self
            .vinyl_sheet
            .as_ref()
            .is_some_and(|s| s.playing_video.is_some())
            && crate::webview::is_open();
        if rolling && !matches!(self.view, LibraryView::Vinyl | LibraryView::CrateSet(_)) {
            if let Some(s) = self.vinyl_sheet.as_mut() {
                s.hidden = true;
            }
        } else if prev_view == LibraryView::Vinyl
            && !matches!(self.view, LibraryView::CrateSet(_))
            && self.vinyl_sheet.is_some()
        {
            self.stop_sheet_video();
            self.vinyl_sheet = None;
        }
        self.reload();
    }

    /// Switch the Library Health window to one of its two tabs and remember the
    /// choice, so reopening the section from the sidebar lands back here. The
    /// reload is explicit: the view-change hook in `update` runs before the content
    /// panel is drawn, so a switch made *inside* the panel would otherwise leave
    /// the new tab's data (the duplicate scan, the missing-file stat) unloaded.
    pub(crate) fn open_health_tab(&mut self, tab: LibraryView, ctx: &egui::Context) {
        self.view = tab.clone();
        self.health_tab = tab;
        self.reload();
        // `poll_duplicates` also runs before the content panel, so a fresh scan
        // needs one more frame to start.
        ctx.request_repaint();
    }

    /// Render the Duplicates view: grouped blocks (identical audio first, then
    /// same-song variants). Each group proposes keeping the ★ best copy and
    /// deleting the rest; every copy carries an instant keep/delete toggle (pure
    /// state — no disk IO, so marking never blocks). When the user is happy, the
    /// toolbar's "Delete N marked" commits every marked copy at once in a
    /// background job: it moves the source files to the Trash (recoverable) and
    /// hands each dropped copy's playlist slots to its kept counterpart.
    pub(crate) fn draw_duplicates(&mut self, ui: &mut egui::Ui) {
        let audio_enabled = self.audio.is_some();

        // Seed a keep/delete proposal for any group we haven't seen yet, and
        // forget decisions for copies that no longer exist. Default proposal:
        // keep the best copy, mark the rest for deletion — the user revises the
        // marks before committing.
        let live: HashSet<Id> = self
            .dup_groups
            .iter()
            .flat_map(|g| g.tracks.iter().map(|t| t.id))
            .collect();
        self.dup_decisions.retain(|id, _| live.contains(id));
        for g in &self.dup_groups {
            let best = best_copy_index(&g.tracks).unwrap_or(0);
            if !self.dup_decisions.contains_key(&g.tracks[best].id) {
                for (i, t) in g.tracks.iter().enumerate() {
                    self.dup_decisions.insert(t.id, i != best);
                }
            }
        }

        // Snapshot everything we draw so the egui closures don't borrow `self`
        // (we need `self` mutably afterwards to apply the collected actions).
        struct CopyView {
            id: Id,
            fmt: String,
            br: String,
            path: PathBuf,
            playing: bool,
            /// The best copy in its group (lossless, else highest bitrate) — the
            /// default keeper, flagged with a ★ badge.
            is_best: bool,
            /// Whether the user currently has this copy marked for deletion.
            marked_delete: bool,
            /// Transcode-quality verdict from the analysis cache. `None` means the
            /// copy hasn't been analyzed for it yet (offer an Analyze button).
            quality: Option<TranscodeVerdict>,
            quality_cut_hz: Option<f32>,
            quality_src: Option<&'static str>,
        }
        struct GroupView {
            kind: DuplicateKind,
            title: String,
            /// Stable group identity, for the "not a duplicate" dismissal.
            key: String,
            /// All copies, best first; each carries its own keep/delete mark.
            copies: Vec<CopyView>,
        }
        // Per-copy transcode-quality verdict, read from the analysis the scan
        // already attached to each copy (this runs every frame, so no catalog
        // reads here). Mirrors the Library "Quality" column: only meaningful at
        // analyzer v6+, where the low-pass cutoff was measured. Copies missing it
        // read as "not analyzed" and get an inline Analyze button below.
        type QualityInfo = (Option<TranscodeVerdict>, Option<f32>, Option<&'static str>);
        let quality: HashMap<Id, QualityInfo> = self
            .dup_groups
            .iter()
            .flat_map(|g| &g.tracks)
            .map(|t| {
                let a = t.analysis.as_ref();
                let v = a
                    .filter(|a| a.analyzer_version >= 6)
                    .map(|a| a.transcode_verdict());
                let cut = a.and_then(|a| a.lowpass_hz);
                let src = a.and_then(|a| a.estimated_source_kbps());
                (t.id, (v, cut, src))
            })
            .collect();
        let make_copy =
            |t: &Track, audio: &Option<AudioEngine>, is_best: bool, marked_delete: bool| {
                let (qv, qcut, qsrc) = quality.get(&t.id).copied().unwrap_or((None, None, None));
                CopyView {
                    id: t.id,
                    fmt: format_label(t.format).to_string(),
                    br: t
                        .properties
                        .as_ref()
                        .and_then(|p| p.bitrate_kbps)
                        .map(|b| format!("{b}k"))
                        .unwrap_or_else(|| "—".into()),
                    path: PathBuf::from(&t.source_path),
                    playing: audio
                        .as_ref()
                        .is_some_and(|a| matches!(a.state_for(t.id), PlayState::Playing)),
                    is_best,
                    marked_delete,
                    quality: qv,
                    quality_cut_hz: qcut,
                    quality_src: qsrc,
                }
            };
        let groups: Vec<GroupView> = self
            .dup_groups
            .iter()
            .map(|g| {
                let best = best_copy_index(&g.tracks).unwrap_or(0);
                let head = &g.tracks[0];
                let title = format!(
                    "{} — {}",
                    head.tags.artist.as_deref().unwrap_or("—"),
                    head.tags.title.as_deref().unwrap_or("—"),
                );
                // Best copy first so it's the default keeper, then the rest in
                // catalog order. Each copy's mark comes from `dup_decisions`.
                let marked = |id: Id| self.dup_decisions.get(&id).copied().unwrap_or(false);
                let mut copies = Vec::with_capacity(g.tracks.len());
                copies.push(make_copy(
                    &g.tracks[best],
                    &self.audio,
                    true,
                    marked(g.tracks[best].id),
                ));
                for (i, t) in g.tracks.iter().enumerate() {
                    if i != best {
                        copies.push(make_copy(t, &self.audio, false, marked(t.id)));
                    }
                }
                GroupView {
                    kind: g.kind,
                    title,
                    key: g.key.clone(),
                    copies,
                }
            })
            .collect();

        let identical_n = groups
            .iter()
            .filter(|g| g.kind == DuplicateKind::Identical)
            .count();
        let variant_n = groups
            .iter()
            .filter(|g| g.kind == DuplicateKind::SameTrack)
            .count();
        let acoustic_n = groups
            .iter()
            .filter(|g| g.kind == DuplicateKind::Acoustic)
            .count();
        // Total copies marked for deletion across every group — drives the
        // "Delete N marked" commit button.
        let marked_total = groups
            .iter()
            .flat_map(|g| &g.copies)
            .filter(|c| c.marked_delete)
            .count();
        // Every copy that still has no transcode-quality verdict — what the
        // top-level "Analyze" button scans in one pass.
        let unanalyzed: Vec<Id> = groups
            .iter()
            .flat_map(|g| &g.copies)
            .filter(|c| c.quality.is_none())
            .map(|c| c.id)
            .collect();

        enum Act {
            Preview(Id, PathBuf),
            Reveal(PathBuf),
            // Set one copy's decision explicitly: `true` marks it for deletion,
            // `false` keeps it. Each copy decides independently — a group may keep
            // several copies or, if every copy is marked, delete the track outright.
            SetDelete(Id, bool),
            // Apply the default proposal to a group: keep `best`, mark the rest.
            Suggest { best: Id, ids: Vec<Id> },
            // Clear every delete mark in a group (keep all of its copies).
            KeepAll(Vec<Id>),
            // Mark a group "not a duplicate" by its stable key — persists, so it
            // never reappears. Deletes nothing.
            NotDuplicate(String),
            // Analyze these copies for the transcode-quality tag (the ids missing
            // a verdict). On completion the duplicates view refreshes and the
            // chips fill in.
            Analyze(Vec<Id>),
        }
        let mut acts: Vec<Act> = Vec::new();
        let mut recompute = false;
        // Set when the user clicks "Delete N marked" — handled after the action
        // loop so this frame's toggles are already applied.
        let mut request_commit = false;

        // The tab the user clicked in the shared Library Health header, applied
        // after the layout closure releases its borrow of `self`.
        let mut switch_tab = None;
        // A count is only honest once a scan has settled; while one is pending the
        // tab shows no number rather than a stale one.
        let dup_count = (!self.dup_dirty && !self.dup_loading).then(|| self.dup_groups.len());

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            switch_tab = health_tabs(ui, &self.view, dup_count, self.missing_count);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // The inspector's pull tab overlays this corner: start left of it.
                ui.add_space(crate::app::INSPECTOR_TAB_W + crate::ui::tokens::space::S2);
                // The same verb as the Missing tab's button, so the pair
                // keeps one width across the tab switch.
                if ui
                    .button("↻ Rescan")
                    .on_hover_note("Re-scan the catalog for duplicates")
                    .clicked()
                {
                    recompute = true;
                }
                // Fixed labels, the counts in the notes: a button that grew
                // with its count, or came and went with it, moved the row.
                let n = unanalyzed.len();
                if ui
                    .add_enabled(
                        n > 0,
                        egui::Button::new(crate::ui::icon_text(
                            crate::ui::phosphor_icons::named(crate::ui::phosphor_icons::app::LIGHTNING),
                            "Analyze for quality",
                            crate::ui::tokens::font::body(),
                        )),
                    )
                    .on_hover_note(format!("Scan {n} unchecked copies for lossy transcodes"))
                    .clicked()
                {
                    acts.push(Act::Analyze(unanalyzed.clone()));
                }
                // The one mutating action: commit every marked copy at once. It
                // runs in the background, so it never blocks reviewing the rest.
                let enabled = marked_total > 0 && !self.is_busy();
                let resp = ui
                    .add_enabled_ui(enabled, |ui| {
                        crate::ui::button::danger(
                            ui,
                            crate::ui::icon_text(
                                named(icons::TRASH),
                                "Delete marked",
                                crate::ui::tokens::font::strong(crate::ui::tokens::font::body().size),
                            ),
                        )
                    })
                    .inner;
                if resp
                    .on_hover_note(format!(
                        "Move {marked_total} marked copies to the Trash. Kept copies inherit \
                         their playlist slots."
                    ))
                    .clicked()
                {
                    request_commit = true;
                }
            });
        });

        // Switching tabs swaps the whole body, so stop drawing this one's.
        if let Some(tab) = switch_tab {
            self.open_health_tab(tab, ui.ctx());
            return;
        }

        if groups.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                // A scan in flight (or queued) means we can't yet claim "none found".
                if self.dup_loading || self.dup_dirty {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Scanning the catalog for duplicates…");
                    });
                } else {
                    ui.heading("No duplicates found");
                    ui.label("Every track is unique by audio content and by artist + title");
                }
            });
            if recompute {
                self.reload();
            }
            return;
        }

        ui.label(
            egui::RichText::new(format!(
                "Groups: {identical_n} identical-audio · {variant_n} same-track variant · \
                 {acoustic_n} sounds-identical.  \
                 Each group keeps the ★ best copy (lossless, else highest bitrate) and marks \
                 the rest for deletion — click any copy's tile to keep or reject it. When \
                 you're happy, hit \"Delete N marked\" to trash every marked copy at once \
                 (recoverable, runs in the background)."
            ))
            .weak(),
        );
        ui.separator();

        // Render one copy as a node tile: a click-to-toggle card showing its
        // keep/reject state, the ★ best badge, format + bitrate, the transcode-
        // quality chip (or an inline Analyze), and Preview / Reveal. Clicking
        // anywhere on the card flips keep⇄reject — the whole tile is the target, so
        // triaging a group is one click per copy. The inner buttons (Analyze /
        // Preview / Reveal) keep their own clicks and never toggle. Rejected tiles
        // read red and dim with a struck-out filename so decisions scan at a glance.
        // Toggling is pure in-memory state — it never touches disk, so it never blocks.
        fn render_tile(ui: &mut egui::Ui, c: &CopyView, audio_enabled: bool, acts: &mut Vec<Act>) {
            const TILE_W: f32 = 252.0;
            const TILE_H: f32 = 104.0;
            let kept = !c.marked_delete;
            let green = egui::Color32::from_rgb(0x3A, 0x8A, 0x4E);
            let red = egui::Color32::from_rgb(0xB0, 0x40, 0x40);

            // Reserve the tile rect first so the inner buttons, added afterwards,
            // sit on top and win their own clicks; the surrounding card click then
            // only fires when it lands on bare tile, not on a button.
            let (rect, tile) =
                ui.allocate_exact_size(egui::vec2(TILE_W, TILE_H), egui::Sense::click());
            let tile = tile.on_hover_cursor(egui::CursorIcon::PointingHand);
            let hovered = tile.hovered();
            // Keep = neutral card with a green edge; reject = red-tinted and darker.
            let (fill, edge) = if kept {
                (
                    egui::Color32::from_gray(if hovered { 0x30 } else { 0x29 }),
                    if hovered {
                        green.gamma_multiply(1.4)
                    } else {
                        green
                    },
                )
            } else {
                (
                    egui::Color32::from_rgb(0x33, 0x24, 0x24),
                    if hovered {
                        red.gamma_multiply(1.4)
                    } else {
                        red
                    },
                )
            };
            ui.painter().rect(
                rect,
                egui::Rounding::same(8.0),
                fill,
                egui::Stroke::new(if kept { 1.5 } else { 2.0 }, edge),
            );

            let mut inner_clicked = false;
            let mut content = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(rect.shrink(9.0))
                    .layout(egui::Layout::top_down(egui::Align::Min))
                    .id_salt(("dup-tile", c.id)),
            );
            let ui = &mut content;
            ui.spacing_mut().item_spacing.y = 5.0;

            // Row 1: keep/reject state pill · ★ best · format + bitrate (right).
            ui.horizontal(|ui| {
                let (pill, pill_bg) = if kept {
                    ("Keep", green)
                } else {
                    ("Reject", red)
                };
                let pill_text = |s: &str, bg| {
                    egui::RichText::new(s)
                        .small()
                        .strong()
                        .color(egui::Color32::WHITE)
                        .background_color(bg)
                };
                // The pill's slot is the wider label's, so flipping it
                // leaves the ★ and everything after it in place.
                let slot = egui::WidgetText::from(pill_text("Reject", red))
                    .into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Small)
                    .size();
                ui.allocate_ui_with_layout(slot, egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.label(pill_text(pill, pill_bg));
                });
                if c.is_best {
                    ui.label(
                        egui::RichText::new(named(icons::STAR))
                            .font(crate::ui::tokens::font::icon(crate::ui::tokens::font::body().size + 2.0))
                            .color(crate::ui::tokens::color::accent()),
                    )
                    .on_hover_note("Best copy: lossless, else highest bitrate");
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.monospace(egui::RichText::new(format!("{} {}", c.fmt, c.br)).strong());
                });
            });

            // Row 2: transcode-quality chip (or inline Analyze) · Preview · Reveal.
            ui.horizontal(|ui| {
                match c.quality {
                    Some(v) => {
                        let (label, bg) = quality_chip(v);
                        ui.label(
                            egui::RichText::new(label)
                                .small()
                                .color(chip_text_color(bg))
                                .background_color(bg),
                        )
                        .on_hover_note(quality_blurb(
                            v,
                            c.quality_cut_hz,
                            c.quality_src,
                        ));
                    }
                    None => {
                        if ui
                            .small_button("Analyze")
                            .on_hover_note("Scan this copy for a lossy transcode")
                            .clicked()
                        {
                            inner_clicked = true;
                            acts.push(Act::Analyze(vec![c.id]));
                        }
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button("Reveal")
                        .on_hover_note("Show in Finder")
                        .clicked()
                    {
                        inner_clicked = true;
                        acts.push(Act::Reveal(c.path.clone()));
                    }
                    if audio_enabled {
                        let label = if c.playing { "⏸" } else { "▶" };
                        // One width for both glyphs, so the swap moves nothing.
                        let w = crate::ui::button::widest(ui, &["⏸", "▶"]);
                        if ui
                            .add(egui::Button::new(label).small().min_size(egui::vec2(w, 0.0)))
                            .on_hover_note("Preview")
                            .clicked()
                        {
                            inner_clicked = true;
                            acts.push(Act::Preview(c.id, c.path.clone()));
                        }
                    }
                });
            });

            // Row 3: filename, struck out when rejected.
            let name = c.path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let mut name_text = egui::RichText::new(name).monospace().small().weak();
            if !kept {
                name_text = name_text.strikethrough();
            }
            ui.add(egui::Label::new(name_text).truncate())
                .on_hover_note(c.path.display().to_string());

            // Whole-tile click toggles keep⇄reject, unless an inner button took it.
            if tile.clicked() && !inner_clicked {
                acts.push(Act::SetDelete(c.id, kept));
            }
            tile.on_hover_note(if kept {
                "Click to mark for deletion"
            } else {
                "Click to keep this copy"
            });
        }

        let render_group = |ui: &mut egui::Ui, g: &GroupView, acts: &mut Vec<Act>| {
            ui.group(|ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(&g.title).strong());
                    let marked = g.copies.iter().filter(|c| c.marked_delete).count();
                    if marked > 0 {
                        // When every copy is marked, the track leaves the catalog
                        // entirely — call that out in a louder colour so it's never
                        // an accident.
                        if marked == g.copies.len() {
                            ui.label(
                                egui::RichText::new("· deletes the whole track")
                                    .small()
                                    .strong()
                                    .color(crate::ui::tokens::color::NEGATIVE),
                            )
                            .on_hover_note("No copy is kept. All copies move to the Trash");
                        } else {
                            ui.label(
                                egui::RichText::new(format!("· {marked} to delete"))
                                    .small()
                                    .color(crate::ui::tokens::color::NEGATIVE),
                            );
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .button("Not a dup")
                            .on_hover_note(
                                "Not the same song. Dismisses this group for good; \
                                 nothing is deleted.",
                            )
                            .clicked()
                        {
                            acts.push(Act::NotDuplicate(g.key.clone()));
                        }
                        let ids: Vec<Id> = g.copies.iter().map(|c| c.id).collect();
                        if ui
                            .button("Keep all")
                            .on_hover_note("Clear every delete mark in this group")
                            .clicked()
                        {
                            acts.push(Act::KeepAll(ids.clone()));
                        }
                        if let Some(best) = g.copies.iter().find(|c| c.is_best).map(|c| c.id) {
                            if ui
                                .button(crate::ui::icon_label(icons::STAR, "Suggest"))
                                .on_hover_note("Keep the best copy, mark the rest for deletion")
                                .clicked()
                            {
                                acts.push(Act::Suggest { best, ids });
                            }
                        }
                    });
                });
                ui.add_space(6.0);
                // Lay the copies out as a wrapping row of node tiles so the dupes
                // of one song read as a cluster of cards rather than a stack.
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(10.0, 10.0);
                    for c in &g.copies {
                        render_tile(ui, c, audio_enabled, acts);
                    }
                });
            });
        };

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if identical_n > 0 {
                    ui.add_space(4.0);
                    ui.heading("Identical audio");
                    for g in groups.iter().filter(|g| g.kind == DuplicateKind::Identical) {
                        render_group(ui, g, &mut acts);
                    }
                }
                if variant_n > 0 {
                    ui.add_space(10.0);
                    ui.heading("Same track, different files");
                    for g in groups.iter().filter(|g| g.kind == DuplicateKind::SameTrack) {
                        render_group(ui, g, &mut acts);
                    }
                }
                if acoustic_n > 0 {
                    ui.add_space(10.0);
                    ui.heading("Sounds identical");
                    for g in groups.iter().filter(|g| g.kind == DuplicateKind::Acoustic) {
                        render_group(ui, g, &mut acts);
                    }
                }
            });

        for act in acts {
            match act {
                Act::Preview(id, path) => self.play_track(id, path),
                Act::Reveal(path) => reveal_in_finder(&path),
                // Setting a decision is pure state — no disk IO, so it never
                // blocks. Each copy is independent: marking every copy in a group is
                // allowed and deletes the track outright (the group header and the
                // commit dialog both flag that), so there's no last-keeper guard.
                Act::SetDelete(id, delete) => {
                    self.dup_decisions.insert(id, delete);
                }
                // Re-apply the default proposal to a group: keep best, mark rest.
                Act::Suggest { best, ids } => {
                    for id in ids {
                        self.dup_decisions.insert(id, id != best);
                    }
                }
                // Clear a group's delete marks — keep everything in it.
                Act::KeepAll(ids) => {
                    for id in ids {
                        self.dup_decisions.insert(id, false);
                    }
                }
                // Run analysis for the copies missing a quality verdict. `force` is
                // false: these ids are exactly the ones not yet analyzed at the
                // current version. On completion `poll_analysis` → `reload`
                // recomputes the duplicate groups (we're in the Duplicates view),
                // so the chips appear without any extra plumbing.
                Act::Analyze(ids) if !ids.is_empty() => {
                    self.spawn_analyze_ids(ids, false);
                }
                Act::Analyze(_) => {}
                // Persist the dismissal and recompute so the group drops out now.
                Act::NotDuplicate(key) => {
                    if let Ok(c) = Catalog::open(&self.db_path) {
                        match c.ignore_duplicate_group(&key) {
                            Ok(()) => {
                                self.status = "Marked as not a duplicate.".into();
                                recompute = true;
                            }
                            Err(e) => self.status = format!("Couldn't dismiss group: {e}"),
                        }
                    }
                }
            }
        }

        // Stage the commit confirmation from what the user sees: in each group the
        // keeper is the first copy still kept (the ★ best when it survives), and
        // every marked copy hands its playlist slots to it. When a group has no
        // keeper (every copy marked), each copy is staged self-referencing
        // (keeper == drop) — the trash worker reads that as "delete outright", so
        // the track and its playlist slots go away with nothing to inherit them.
        if request_commit && !self.is_busy() {
            let mut batch: Vec<(Id, Id, PathBuf)> = Vec::new();
            for g in &groups {
                let keeper = g.copies.iter().find(|c| !c.marked_delete).map(|c| c.id);
                for c in g.copies.iter().filter(|c| c.marked_delete) {
                    batch.push((keeper.unwrap_or(c.id), c.id, c.path.clone()));
                }
            }
            if batch.is_empty() {
                self.status = "Nothing marked for deletion.".into();
            } else {
                self.dup_confirm_pos = ui.ctx().pointer_interact_pos();
                self.dup_pending_bulk = Some(batch);
            }
        }

        // Confirmation for the staged "delete marked" batch. Confirming hands the
        // batch to a background job (non-blocking); `poll_worker` reloads and
        // recomputes the groups when it finishes. Built once per frame so the
        // closure can stage the spawn without re-borrowing `self`.
        let mut spawn_batch: Option<Vec<(Id, Id, PathBuf)>> = None;
        if let Some(batch) = self.dup_pending_bulk.clone() {
            let n = batch.len();
            let mut close = false;
            // Esc cancels (see `confirm_window`) — no need to aim at Cancel.
            let mut stays = true;
            // Copies staged self-referencing (keeper == drop) belong to groups where
            // every copy was marked — those remove the track entirely, so warn.
            let whole_track = batch.iter().filter(|(k, d, _)| k == d).count();
            confirm_window(
                "Delete marked duplicates",
                self.dup_confirm_pos,
                &mut stays,
                ui.ctx(),
                |ui| {
                    ui.label(format!(
                        "Move {n} marked cop{} to the Trash and remove {} from the catalog? \
                     The kept copy in each group stays.",
                        if n == 1 { "y" } else { "ies" },
                        if n == 1 { "it" } else { "them" },
                    ));
                    if whole_track > 0 {
                        ui.label(
                            crate::ui::icon_text_in(named(icons::WARNING), &if whole_track == 1 {
                                "One of these is in a group with no copy kept — \
                             that track leaves the catalog entirely."
                                    .to_string()
                            } else {
                                format!(
                                    "{whole_track} of these are in groups with no copy kept — \
                                 those tracks leave the catalog entirely."
                                )
                            }, crate::ui::tokens::font::body(), crate::ui::tokens::color::NEGATIVE),
                        );
                    }
                    egui::ScrollArea::vertical()
                        .max_height(200.0)
                        .show(ui, |ui| {
                            for (_, _, path) in &batch {
                                let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
                                ui.label(egui::RichText::new(name).weak().monospace())
                                    .on_hover_note(path.display().to_string());
                            }
                        });
                    ui.add_space(6.0);
                    match choices(
                        ui,
                        &[
                            Choice::cancel("Cancel"),
                            Choice::danger(format!("Move {n} to Trash")),
                        ],
                    ) {
                        Some(0) => close = true,
                        Some(_) => {
                            spawn_batch = Some(batch.clone());
                            close = true;
                        }
                        None => {}
                    }
                },
            );
            if close || !stays {
                self.dup_pending_bulk = None;
                self.dup_confirm_pos = None;
            }
        }
        if let Some(batch) = spawn_batch {
            // Hand off to the background worker; the view stays interactive and
            // reloads itself when the job reports Done.
            self.spawn_trash_marked(ui.ctx().clone(), batch);
        }

        if recompute {
            self.reload();
        }
    }

    /// Render the Missing files view: every track whose source file is gone from
    /// disk, as a review list. Each can be relocated (pick a folder; files found by
    /// name + content fingerprint are repointed) or removed — removal drops only the
    /// stale catalog row (and its playlist/analysis links), never a real file, since
    /// the file is already gone. Mirrors the Duplicates view's staged-action +
    /// confirmation pattern.
    /// The "Vinyl Collection" view: a grid of large cover icons backed by the
    /// local Discogs cache, with a Refresh button that re-syncs from Discogs.
    /// Records the user *wants* follow in their own Wantlist section below,
    /// rendered by the same grid from the same sync.
    /// Body of the vinyl toolbar's Filters popup: year range, format
    /// families, the seller-only facets, then the genre/style tag lists. One
    /// popup instead of a control per facet, so the toolbar stays a single
    /// row. Toggles don't close the menu — stacking several constraints is
    /// the point. `genre_options` is the current scope's tag census;
    /// `import_genredb` is handed back to the caller because the download job
    /// must start after the toolbar releases its borrows.
    #[allow(clippy::too_many_arguments)]
    /// The grid/list toggle for the record shelves. One segmented button, not
    /// two: the pair is a single choice, and in one frame it takes less of the
    /// row than two buttons and a gap. Writes the choice straight to config;
    /// the toolbar saves it with the sort when either changed.
    fn vinyl_view_toggle(&mut self, ui: &mut egui::Ui) {
        let list_mode = self.config.vinyl_view == "list";
        let pick = crate::ui::button::segmented(
            ui,
            Some(if list_mode { 1 } else { 0 }),
            &[
                crate::ui::button::Segment {
                    icon: "",
                    label: "⊞",
                    tip: "Show records as a wall of covers",
                },
                crate::ui::button::Segment {
                    icon: "",
                    label: "☰",
                    tip: "Show records as compact rows",
                },
            ],
        );
        match pick {
            Some(0) => self.config.vinyl_view = "grid".to_string(),
            Some(1) => self.config.vinyl_view = "list".to_string(),
            _ => {}
        }
    }

    fn vinyl_filter_popup(
        &mut self,
        m: &mut crate::ui::menu::MenuUi,
        seller_mode: bool,
        busy: bool,
        genre_options: &[(String, usize)],
        seller_tagged: usize,
        import_genredb: &mut bool,
    ) {
        use crate::ui::tokens::{color, font, space};
        // Free-form facet rows (inputs, chips) indent to the menu's row text
        // inset so they align with the animated rows around them, and every
        // facet's label takes one column so the controls after it line up.
        let pad = space::S3;
        let label_w = 64.0;
        let facet_label = |ui: &mut egui::Ui, text: &str| {
            ui.add_space(pad);
            let r = ui.label(egui::RichText::new(text).color(color::LABEL_3));
            ui.add_space((label_w - r.rect.width()).max(0.0));
        };

        // The tag finder and Clear share the top row. The finder's text, like
        // the shop picker's, lives in egui's memory under the menu and starts
        // empty, focused, on every open: typing a style's name is how a digger
        // reaches one in a list of a hundred. Clear keeps its slot while
        // greyed, so the first filter picked moves nothing.
        let fresh = m.just_opened();
        let find_id = m.ui().id().with("tag_find");
        let all_id = m.ui().id().with("tag_all");
        let mut find: String = if fresh {
            String::new()
        } else {
            m.ui().data(|d| d.get_temp(find_id)).unwrap_or_default()
        };
        // Whether each list shows whole: [genres, styles].
        let mut show_all: [bool; 2] = if fresh {
            [false; 2]
        } else {
            m.ui().data(|d| d.get_temp(all_id)).unwrap_or_default()
        };
        let active = self.vinyl_flt.active(seller_mode) > 0;
        let mut enter = false;
        crate::ui::control_row(m.ui(), |ui| {
            ui.horizontal(|ui| {
                ui.add_space(pad);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(pad);
                    let clear = ui
                        .add_enabled(active, egui::Button::new("Clear"))
                        .on_hover_note("Clear every filter")
                        .clicked();
                    if clear {
                        self.vinyl_flt.clear();
                    }
                    let field = crate::ui::field::Field::singleline(&mut find)
                        .hint("Find a style or genre")
                        .width(ui.available_width() - crate::ui::field::margin().sum().x)
                        .show(ui);
                    enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if fresh || enter {
                        field.request_focus();
                    }
                });
            });
        });
        let mut query = find.trim().to_lowercase();

        // Saved sets sit above the facets. The section is always drawn and
        // the action row keeps its slot whichever way it reads (Save greyed
        // with nothing set, Save lit, Forget), so flipping it moves nothing
        // below.
        m.header("Saved filters");
        let cur = self.vinyl_flt.normalized();
        let checked = self.config.vinyl_saved.iter().position(|s| *s == cur);
        let mut pick = None;
        // Four rows before the list scrolls.
        m.scroll(110.0, |m| {
            for (i, s) in self.config.vinyl_saved.iter().enumerate() {
                if m.selectable(checked == Some(i), s.label()) && checked != Some(i) {
                    pick = Some(i);
                }
            }
        });
        if let Some(i) = pick {
            // Every facet is replaced; the search text is its own box and stays.
            self.vinyl_flt = self.config.vinyl_saved[i].clone();
        }
        // The slot reads Forget on the pick's own frame, not one later.
        let checked = pick.or(checked);
        match checked {
            Some(i) => {
                if m.item_danger("Forget this set")
                    .on_hover_note("Drops it from the list, the filters stay on")
                    .clicked()
                {
                    self.config.vinyl_saved.remove(i);
                    self.save_config();
                }
            }
            None => {
                // Anything set counts, a seller facet on a shelf too: the set
                // is saved whole and applies wherever it is picked.
                let mut save = false;
                m.enabled(self.vinyl_flt.active(true) > 0, |m| {
                    save = m.item("Save these filters");
                });
                if save {
                    self.config.vinyl_saved.push(cur);
                    self.save_config();
                }
            }
        }
        m.separator();

        crate::ui::control_row(m.ui(), |ui| {
            ui.horizontal(|ui| {
                facet_label(ui, "Year");
                ui.add(
                    crate::ui::field::Field::singleline(&mut self.vinyl_flt.year_from)
                        .width(56.0)
                        .hint("from"),
                );
                ui.label("–");
                ui.add(
                    crate::ui::field::Field::singleline(&mut self.vinyl_flt.year_to)
                        .width(56.0)
                        .hint("to"),
                );
            });
        });
        crate::ui::control_row(m.ui(), |ui| {
            ui.horizontal(|ui| {
                facet_label(ui, "Format");
                for fam in FORMAT_FAMILIES {
                    let on = self.vinyl_flt.formats.iter().any(|f| f == fam);
                    if ui.selectable_label(on, fam).clicked() {
                        if on {
                            self.vinyl_flt.formats.retain(|f| f != fam);
                        } else {
                            self.vinyl_flt.formats.push(fam.to_string());
                        }
                    }
                }
            });
        });

        if seller_mode {
            crate::ui::control_row(m.ui(), |ui| {
                ui.horizontal(|ui| {
                    facet_label(ui, "Price");
                    ui.add(
                        crate::ui::field::Field::singleline(&mut self.vinyl_flt.price_max)
                            .width(56.0)
                            .hint("any"),
                    )
                    .on_hover_note("Ceiling in the shop's own listing currency");
                    ui.add_space(space::S3);
                    ui.label(egui::RichText::new("Condition").color(color::LABEL_3));
                    let current = self.vinyl_flt.min_grade;
                    let label = current
                        .and_then(|r| {
                            crate::sellers::GRADE_FLOORS
                                .iter()
                                .find(|(_, g)| *g == r)
                                .map(|(l, _)| *l)
                        })
                        .unwrap_or("Any");
                    egui::ComboBox::from_id_salt("vinyl-grade-floor")
                        .selected_text(label)
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(current.is_none(), "Any").clicked() {
                                self.vinyl_flt.min_grade = None;
                            }
                            for (l, rank) in crate::sellers::GRADE_FLOORS {
                                if ui.selectable_label(current == Some(rank), l).clicked() {
                                    self.vinyl_flt.min_grade = Some(rank);
                                }
                            }
                        });
                });
            });
            crate::ui::control_row(m.ui(), |ui| {
                ui.horizontal(|ui| {
                    facet_label(ui, "Hide");
                    let f = &mut self.vinyl_flt;
                    for (on, label, note) in [
                        (&mut f.hide_owned, "Owned", "Hide records I own"),
                        (&mut f.hide_wanted, "Wantlist", "Hide wantlist records"),
                        (&mut f.hide_viewed, "Seen", "Hide records I've seen"),
                    ] {
                        if ui.selectable_label(*on, label).on_hover_note(note).clicked() {
                            *on = !*on;
                        }
                    }
                });
            });
        }
        crate::ui::control_row(m.ui(), |ui| {
            ui.horizontal(|ui| {
                facet_label(ui, "Bandcamp");
                let seg = crate::ui::button::Segment { icon: "", label: "", tip: "" };
                let pick = crate::ui::button::segmented(
                    ui,
                    Some(usize::from(self.vinyl_flt.bandcamp)),
                    &[
                        crate::ui::button::Segment { label: "Any", tip: "Every record", ..seg },
                        crate::ui::button::Segment { label: "Listed", tip: "Only records on Bandcamp", ..seg },
                        crate::ui::button::Segment { label: "In stock", tip: "Only records with vinyl to buy on Bandcamp", ..seg },
                    ],
                );
                if let Some(i) = pick {
                    self.vinyl_flt.bandcamp = i as u8;
                }
                let (checked, asked) = self.bandcamp_coverage;
                if self.vinyl_flt.bandcamp > 0 && checked < asked {
                    crate::ui::info_note(ui, format!("Checked {checked} of {asked} records"));
                }
            });
        });
        m.separator();

        // Genres and styles, split back out of the merged tag census: the
        // coarse Discogs vocabulary is a closed set, so a tag on it is a
        // genre and everything else is a style. Both toggle into the same
        // selection, combined as the All/Any switch says.
        if genre_options.is_empty() {
            m.header("Genres and styles");
            m.note(if seller_mode {
                "No genre tags known for this stock yet."
            } else {
                "No genre tags yet. Refresh to pull them from Discogs."
            });
        } else {
            let coverage = seller_mode.then(|| {
                let n = self.seller_listings.len();
                let mut s = if seller_tagged < n {
                    format!("Tags known for {seller_tagged} of {n} records")
                } else {
                    format!("Tags known for all {n} records")
                };
                if let Some((dump, kept)) = &self.genredb_info {
                    s += &format!(". Genre database: dump {dump}, {}M releases", kept / 1_000_000);
                }
                s
            });
            m.ui().add_space(space::S1);
            crate::ui::control_row(m.ui(), |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(pad);
                    ui.label(
                        egui::RichText::new("Genres and styles")
                            .font(font::strong(font::footnote().size))
                            .color(color::LABEL_3),
                    );
                    if let Some(c) = coverage {
                        crate::ui::info_note(ui, c);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(pad);
                        let seg = crate::ui::button::Segment { icon: "", label: "", tip: "" };
                        let pick = crate::ui::button::segmented(
                            ui,
                            Some(usize::from(self.vinyl_flt.tags_any)),
                            &[
                                crate::ui::button::Segment { label: "All", tip: "Every tag picked", ..seg },
                                crate::ui::button::Segment { label: "Any", tip: "Any tag picked", ..seg },
                            ],
                        );
                        if let Some(i) = pick {
                            self.vinyl_flt.tags_any = i == 1;
                        }
                    });
                });
            });

            let (genres, styles): (Vec<&(String, usize)>, Vec<&(String, usize)>) = genre_options
                .iter()
                .partition(|(t, _)| is_coarse_genre(t));
            let is_picked = |genres: &[String], tag: &str| genres.iter().any(|g| g.eq_ignore_ascii_case(tag));
            // Enter picks the first match not yet picked and empties the
            // finder for the next name.
            if enter && !query.is_empty() {
                let hit = genres.iter().chain(&styles).find(|(t, _)| {
                    t.to_lowercase().contains(&query) && !is_picked(&self.vinyl_flt.genres, t)
                });
                if let Some((t, _)) = hit {
                    self.vinyl_flt.genres.push(t.clone());
                }
                find.clear();
                query.clear();
            }
            // The biggest few of each list show, with every pick wherever it
            // ranks, all in census order: a pick never moves under the
            // pointer and never scrolls out of reach. The finder or the
            // list's All row shows the rest.
            let mut any_row = false;
            // The list gives up height before the popup runs past the
            // window's bottom edge (a short laptop window), never below a
            // few rows.
            let room = m.ui().ctx().screen_rect().bottom() - m.ui().cursor().top() - 60.0;
            m.scroll_inset(room.clamp(120.0, 248.0), space::S2, |m| {
                for (k, (title, list, top)) in
                    [("Genres", &genres, 4), ("Styles", &styles, 8)].into_iter().enumerate()
                {
                    let rows: Vec<&(String, usize)> = list
                        .iter()
                        .enumerate()
                        .filter(|(i, (t, _))| {
                            is_picked(&self.vinyl_flt.genres, t)
                                || if query.is_empty() {
                                    show_all[k] || *i < top
                                } else {
                                    t.to_lowercase().contains(&query)
                                }
                        })
                        .map(|(_, r)| *r)
                        .collect();
                    if rows.is_empty() {
                        continue;
                    }
                    any_row = true;
                    m.header(title);
                    for (tag, n) in rows {
                        let selected = is_picked(&self.vinyl_flt.genres, tag);
                        if m.selectable_detail(selected, tag, n.to_string()) {
                            if selected {
                                self.vinyl_flt.genres.retain(|g| !g.eq_ignore_ascii_case(tag));
                            } else {
                                self.vinyl_flt.genres.push(tag.clone());
                            }
                        }
                    }
                    if query.is_empty() && list.len() > top {
                        let label = if show_all[k] {
                            "Fewer".to_string()
                        } else {
                            format!("All {} {}", list.len(), title.to_lowercase())
                        };
                        // In the label column, under the names it opens.
                        if m.selectable(false, label) {
                            show_all[k] = !show_all[k];
                        }
                    }
                }
                if !any_row {
                    m.note("No tag matches that");
                }
            });
        }
        m.ui().data_mut(|d| {
            d.insert_temp(find_id, find);
            d.insert_temp(all_id, show_all);
        });

        // The bulk answer to partial coverage: one dump import tags (nearly)
        // everything; until then the paced per-release fetch is the fallback.
        if seller_mode && self.genredb_info.is_none() {
            let clicked = m
                .ui()
                .horizontal(|ui| {
                    ui.add_space(pad);
                    ui.add_enabled(!busy, egui::Button::new("⬇ Import genre database").small())
                        .on_hover_note(
                            "Download every vinyl release's genre tags once \
                             (a few hundred MB, prebuilt monthly from the \
                             Discogs dump) so tags resolve locally and \
                             instantly, for every shop",
                        )
                        .clicked()
                })
                .inner;
            if clicked {
                *import_genredb = true;
                m.close();
            }
        }
        // The list scrolls under the panel's edge; this keeps it off the border.
        m.ui().add_space(space::S3);
    }

    pub(crate) fn draw_vinyl(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let busy = self.is_busy();
        let mut refresh = false;
        // The Sellers tab is a different animal from the two shelves — someone
        // else's crates, with its own header controls — so the shelf-specific
        // toolbar pieces below are skipped for it.
        let seller_mode = self.vinyl_tab == VinylTab::Sellers;
        // The map has no sort, layout or filters of its own: the search box
        // lights matching records in place, and that's the whole toolbar.
        let graph_mode = self.vinyl_tab == VinylTab::Graph;
        // The user's Discogs collection page, known once a sync has resolved the
        // username. `None` until the first sync.
        // Whichever shelf is showing, its own Discogs page is what the link
        // opens — the button belongs to the tab, not to the view.
        let (list_path, list_tip) = match self.vinyl_tab {
            VinylTab::Shelf(VinylList::Wantlist) => ("wants", "Open your wantlist on discogs.com"),
            _ => ("collection", "Open your collection on discogs.com"),
        };
        let collection_url = {
            let u = self.config.discogs_username.trim();
            (!u.is_empty()).then(|| format!("https://www.discogs.com/user/{u}/{list_path}"))
        };

        // Sort choice, persisted across launches. Read once per frame so the
        // menu below can write it back without borrowing the config twice.
        let mut sort = self.config.vinyl_sort;
        let mut ascending = self.config.vinyl_sort_ascending;
        // Layout choice (wall of covers vs rows), persisted like the sort. The
        // toggle writes the config directly; this snapshot decides whether to
        // save once the toolbar's borrows are released.
        let view_before = self.config.vinyl_view.clone();

        // Counts for the tab labels. They filter the same way the grids do, so a
        // search narrows both tabs and you can see which shelf holds the hits
        // without switching to it.
        let query = self.vinyl_filter.trim().to_lowercase();
        // Structured filters from the Filters popup. Genre tags are AND'd (a
        // record must carry every one) or, in Any mode, OR'd (one is enough),
        // and the year/format facets AND alongside. Seller-only facets don't
        // apply to the shelves.
        let flt = self.vinyl_flt.clone();
        let keep = |v: &&VinylRecord| {
            (query.is_empty() || vinyl_matches(v, &query))
                && flt.genres_keep(&v.genres)
                && flt.year_keep(v.year)
                && flt.format_keep(v.format.as_deref())
        };
        let owned_recs: Vec<VinylRecord> = self.vinyl.iter().filter(keep).cloned().collect();
        let wanted_recs: Vec<VinylRecord> = self.wantlist.iter().filter(keep).cloned().collect();
        let asked = (owned_recs.len(), wanted_recs.len());
        let (owned_recs, owned_unchecked) =
            flt.bandcamp_split(&self.bandcamp_status, owned_recs, |v| v.release_id);
        let (wanted_recs, wanted_unchecked) =
            flt.bandcamp_split(&self.bandcamp_status, wanted_recs, |v| v.release_id);
        // Only the shelf on screen is checked; the sellers tab asks for its own.
        if let VinylTab::Shelf(list) = self.vinyl_tab {
            let (asked, unchecked) = match list {
                VinylList::Collection => (asked.0, owned_unchecked),
                VinylList::Wantlist => (asked.1, wanted_unchecked),
            };
            self.bandcamp_coverage = (asked - unchecked.len(), asked);
            self.check_bandcamp(
                unchecked
                    .into_iter()
                    .take(BANDCAMP_BATCH)
                    .map(|v| (v.release_id, v.artist, v.title))
                    .collect(),
            );
        }

        // Every genre tag occurring in the current scope (the active shelf, or
        // the current seller's crates) — the genre menu's option list. Each
        // tag's count is the Discogs facet count: how many records carry it
        // among those matching the tags already picked (in Any mode, among
        // the whole scope, since a pick widens), so a tag that would
        // narrow the shelf to nothing reads 0. The list itself and its order
        // come from the whole scope, not the matching part: a row that
        // dropped out or re-ranked on every pick made the open popup change
        // height and shuffle under the pointer. For sellers, also count how
        // many listings have known tags at all: their tags come from caches
        // (see `seller_genres`), and a filter that silently drops untagged
        // records should say so.
        let (genre_options, seller_tagged) = {
            // tag -> (records in scope carrying it, of those, records that
            // also match the picked tags)
            let mut counts: std::collections::BTreeMap<&str, (usize, usize)> =
                std::collections::BTreeMap::new();
            let mut tagged = 0usize;
            fn census<'a>(
                counts: &mut std::collections::BTreeMap<&'a str, (usize, usize)>,
                keep: bool,
                tags: &'a [String],
            ) {
                for t in tags {
                    let e = counts.entry(t.as_str()).or_default();
                    e.0 += 1;
                    e.1 += usize::from(keep);
                }
            }
            match self.vinyl_tab {
                VinylTab::Shelf(list) => {
                    let recs = match list {
                        VinylList::Collection => &self.vinyl,
                        VinylList::Wantlist => &self.wantlist,
                    };
                    for r in recs {
                        census(&mut counts, flt.genres_keep(&r.genres), &r.genres);
                    }
                }
                VinylTab::Graph => {}
                VinylTab::Sellers => {
                    for l in &self.seller_listings {
                        if let Some(tags) = self.seller_genres.get(&l.release_id) {
                            tagged += 1;
                            census(&mut counts, flt.genres_keep(tags), tags);
                        }
                    }
                }
            }
            let mut v: Vec<(String, usize, usize)> = counts
                .into_iter()
                .map(|(t, (total, n))| (t.to_string(), total, n))
                .collect();
            // Biggest crates first; the tail is alphabetical for scanning.
            v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            // Any mode widens, so a tag's count is every record carrying it;
            // All mode narrows, so it is the records that also match the picks.
            let mut v: Vec<(String, usize)> = v
                .into_iter()
                .map(|(t, total, n)| (t, if flt.tags_any { total } else { n }))
                .collect();
            // Keep every active tag visible even when the current scope has no
            // record carrying it, so it can be seen and cleared.
            for g in &flt.genres {
                if !v.iter().any(|(t, _)| t.eq_ignore_ascii_case(g)) {
                    v.push((g.clone(), 0));
                }
            }
            (v, tagged)
        };

        // Set inside the genre menu; applied after the toolbar closes its
        // borrows.
        let mut import_genredb = false;
        // The toolbar keeps the panel's inset on every side: the central
        // frame gives it left, right and above, and the same gap is laid down
        // below before the hairline, so the row sits centred in its bar.
        let pad = crate::ui::tokens::space::S3;
        // The gap between the tabs and the search field, and the narrowest
        // the field gets.
        const TAB_GAP: f32 = 10.0;
        const FIELD_MIN_W: f32 = 200.0;
        // A row of controls around the search field: every button on it
        // takes the field's height (see `ui::control_row`).
        ui.horizontal(|ui| crate::ui::control_row(ui, |ui| {
            // Collection and wantlist are two shelves of the same kind, so they're
            // tabs: with a big collection the wantlist used to sit a full scroll
            // below, and neither shelf could be reached quickly from the other.
            // What the rest of the row cannot do without: the search field
            // at its narrowest, its clear slot, and the right-hand group
            // down to its glyphs. Short of that, the tabs give up their words.
            use crate::ui::button::widest;
            let stock_label = |s: &str| crate::ui::icon_text(named(icons::PACKAGE), s, crate::ui::tokens::font::body());
            let gap = ui.spacing().item_spacing.x;
            let discogs_w = |ui: &egui::Ui, label| if collection_url.is_some() { widest(ui, &[label]) + gap } else { 0.0 };
            let view_toggle_w = widest(ui, &["⊞"]) + widest(ui, &["☰"]);
            let sort_compact_w = widest(ui, &["⇅ ↑", "⇅ ↓"]);
            let rest = TAB_GAP
                + FIELD_MIN_W
                + crate::ui::control_h(ui)
                + widest(ui, &["↻"])
                + discogs_w(ui, "↗")
                + sort_compact_w
                + view_toggle_w
                + widest(ui, &[stock_label("999")])
                + 5.0 * gap;
            if let Some(tab) = vinyl_tabs(ui, self.vinyl_tab, rest) {
                self.vinyl_tab = tab;
            }
            // Search sits right of the tabs: it's the fastest way through
            // a wall of covers, so it shouldn't be hiding out with the utility
            // buttons on the far right.
            ui.add_space(TAB_GAP);
            let hint = if seller_mode && self.seller_all {
                "Search all shops"
            } else if seller_mode {
                "Search this shop"
            } else if graph_mode {
                "Find on the map"
            } else {
                "Search vinyl"
            };
            // Every structured filter — year range, format, genre + style
            // tags, and the seller-only facets — lives behind one popup,
            // opened from a small button inside the search box: the filters
            // narrow the same search, so they sit in its field rather than
            // beside it. The button wears the active-constraint count and
            // names the set on hover.
            let active = flt.active(seller_mode);
            let flt_label = crate::ui::icon_text(
                named(icons::FUNNEL),
                &if active == 0 { "Filters".to_string() } else { format!("Filters ({active})") },
                crate::ui::tokens::font::callout(),
            );
            // The Market's shop sits in the field too, left of the filters:
            // the shop is what the search searches. One width on every tab,
            // so the field and the text typed in it hold still across a
            // tab switch; a narrow window takes it out of the field (the
            // right-hand group keeps its room) and then out of the shop's
            // name, about 8 pt a letter past the filters and the text.
            let field_w = (ui.available_width() - 340.0).clamp(FIELD_MIN_W, 380.0);
            let name_chars = (((field_w - 170.0) / 8.0) as usize).clamp(6, 18);
            let shop_label = seller_mode.then(|| self.shop_segment_label(name_chars));
            let mut field = crate::ui::field::Field::singleline(&mut self.vinyl_filter)
                .width(field_w)
                .hint(hint);
            if let Some(label) = shop_label {
                field = field.trailing(label);
            }
            if !graph_mode {
                field = field.trailing(flt_label);
            }
            let mut trailing = field.show_with_trailing(ui).trailing.into_iter();
            let shop_btn = if seller_mode { trailing.next() } else { None };
            let flt_btn = trailing.next().map(|b| {
                b.on_hover_note(if active == 0 {
                    "Filter by year, format, genre and style; each added constraint narrows further"
                        .to_string()
                } else {
                    flt.label()
                })
            });
            // The ✖ keeps its slot even while hidden, so the view toggle and
            // everything right of it stay put as a search is typed or
            // cleared. The slot is the button's own size, a square at the
            // row's height, and the button fills it, so the two agree.
            // Allocated outright, not through a child ui: a child with
            // nothing in it takes no room, and the toggle used to step
            // left the moment the search was cleared.
            let side = crate::ui::control_h(ui);
            let (slot, _) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
            if !self.vinyl_filter.is_empty()
                && ui
                    .put(slot, egui::Button::new("✖"))
                    .on_hover_note("Clear the search")
                    .clicked()
            {
                self.vinyl_filter.clear();
            }
            if let Some(shop_btn) = &shop_btn {
                self.draw_shop_segment(ui, ctx, shop_btn);
            }
            if graph_mode {
                // What the map gathers around: artists, or genre clouds.
                // Switching re-homes every record in place and the springs
                // carry it to its new cloud.
                ui.add_space(6.0);
                let current = self.config.graph_arrange;
                let mut pick = current;
                if ui
                    .selectable_label(current == graph::Arrange::Artists, "Artists")
                    .on_hover_note("Gather records around their artists")
                    .clicked()
                {
                    pick = graph::Arrange::Artists;
                }
                if ui
                    .selectable_label(current == graph::Arrange::Genres, "Genre clouds")
                    .on_hover_note("Gather records into clouds by style")
                    .clicked()
                {
                    pick = graph::Arrange::Genres;
                }
                if pick != current {
                    self.config.graph_arrange = pick;
                    self.save_config();
                }
                // Which kinds of record are on the map. Each row toggles
                // one kind and the menu stays open, so a dig's flood of
                // discovered records can be hidden in one click and the
                // shelves come back. The button wears the hidden count.
                ui.add_space(6.0);
                let hidden_n = graph::Status::hidden(&self.config.graph_hide).len();
                // The label holds still; the hidden count lives in the note
                // and in the menu's own rows.
                let show_btn = ui.button(crate::ui::icon_label(icons::FUNNEL, "Show")).on_hover_note(if hidden_n == 0 {
                    "Choose which records are on the map: your collection, your wantlist, and the records dug to".to_string()
                } else {
                    format!("Choose which records are on the map. {hidden_n} kinds hidden")
                });
                let counts = self.map_status_counts();
                let mut hide = self.config.graph_hide.clone();
                let mut clear_dug = false;
                crate::ui::menu::dropdown(&show_btn, 240.0, |m| {
                    if hidden_n > 0 {
                        m.ui().horizontal(|ui| {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .small_button("Clear")
                                        .on_hover_note("Show every kind of record")
                                        .clicked()
                                    {
                                        hide.clear();
                                    }
                                },
                            );
                        });
                    }
                    for (status, n) in counts {
                        let on = !hide.iter().any(|k| k == status.key());
                        if m.selectable_detail(on, status.label(), n.to_string()) {
                            if on {
                                hide.push(status.key().to_string());
                            } else {
                                hide.retain(|k| k != status.key());
                            }
                        }
                    }
                    m.separator();
                    if m.item_danger("Forget discovered records").clicked() {
                        clear_dug = true;
                        m.close();
                    }
                });
                if hide != self.config.graph_hide {
                    self.config.graph_hide = hide;
                    self.save_config();
                }
                if clear_dug {
                    self.confirm_clear_dug = true;
                }
                ui.add_space(6.0);
                // The radio: play a record, dig to the next, keep going.
                let on = self.radio.on;
                // One width for both glyphs, so Fit stays put when the
                // radio comes on.
                let radio_w = crate::ui::button::widest(ui, &["■ Radio", "▶ Radio"]);
                if ui
                    .add_sized(
                        [radio_w, ui.spacing().interact_size.y],
                        egui::SelectableLabel::new(on, if on { "■ Radio" } else { "▶ Radio" }),
                    )
                    .on_hover_note(if on {
                        "Switch the radio off"
                    } else {
                        "Play a record, dig to the next, and keep going. Starts from the record the map is standing on, or one off your shelves"
                    })
                    .clicked()
                {
                    self.radio_toggle();
                }
                ui.add_space(6.0);
                if ui
                    .button("⊙ Fit")
                    .on_hover_note(
                        "Show the whole map. Scroll or pinch to zoom, drag to move, \
                         double-click a record to lean in",
                    )
                    .clicked()
                {
                    let rect = self.graph_rect;
                    self.graph_fit(rect, graph::MapScope::Library);
                }
                return;
            }
            if let Some(flt_btn) = &flt_btn {
                crate::ui::menu::dropdown(flt_btn, 320.0, |m| {
                    self.vinyl_filter_popup(
                        m,
                        seller_mode,
                        busy,
                        &genre_options,
                        seller_tagged,
                        &mut import_genredb,
                    );
                });
            }
            // The right-hand group is laid from the right edge in, so in a
            // narrow window it ran back over the view toggle: when the row
            // has no room for the full labels, every button drops to its
            // glyph. Whether it does is a question of the window's width
            // alone: the need is measured from the fullest set any tab
            // shows (the wantlist's, with room for a three-digit stock
            // count), so all three tabs flip at one width and a button
            // shared between tabs keeps its place across a switch.
            let sort_labels: Vec<String> = [VinylSort::Added, VinylSort::Price, VinylSort::Artist]
                .iter()
                .flat_map(|o| ["↑", "↓"].map(|a| format!("⇅ {} {a}", o.label())))
                .collect();
            let sort_full_w = widest(ui, &sort_labels.iter().map(String::as_str).collect::<Vec<_>>());
            let need = widest(ui, &["↻ Refresh"])
                + discogs_w(ui, "↗ Open in Discogs")
                + sort_full_w
                + view_toggle_w
                + widest(ui, &[stock_label("In stock (999)")])
                + 3.0 * gap;
            let compact = need > ui.available_width();
            // The sort button is as wide as its widest option, so picking
            // another field moves nothing beside it.
            let sort_w = if compact { sort_compact_w } else { sort_full_w };
            // Sized for a three-digit count, so the count changing moves nothing.
            let stock_w = widest(ui, &[stock_label(if compact { "999" } else { "In stock (999)" })]);
            // Grid vs list: one layout choice for all three tabs. A wall of
            // covers browses; rows compare — price, year and format line up.
            // It sits at the right, beside the sort: both say how the records
            // are laid out, so they read as one group. The sellers tab has
            // none of the group's other buttons, so the toggle is set where
            // the shelf tabs put it, past the room they take.
            if seller_mode {
                let shared = widest(ui, &[if compact { "↻" } else { "↻ Refresh" }])
                    + discogs_w(ui, if compact { "↗" } else { "↗ Open in Discogs" })
                    + sort_w
                    + 2.0 * gap;
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // The open shop's cart takes the far end of that room.
                    let room = ui.available_width();
                    self.draw_shop_cart(ui, ctx);
                    ui.add_space((shared - (room - ui.available_width())).max(0.0));
                    self.vinyl_view_toggle(ui);
                });
                return;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(!busy, |ui| {
                    if ui
                        .button(if compact { "↻" } else { "↻ Refresh" })
                        .on_hover_note(
                            "Sync with Discogs, download missing covers and check prices",
                        )
                        .clicked()
                    {
                        refresh = true;
                    }
                });
                if let Some(url) = &collection_url {
                    if ui
                        .button(if compact { "↗" } else { "↗ Open in Discogs" })
                        .on_hover_note(list_tip)
                        .clicked()
                    {
                        open_url(url);
                    }
                }
                // Sort: field first, then a direction pair whose wording follows
                // the field ("Newest first" reads better than "Descending").
                let arrow = if ascending { "↑" } else { "↓" };
                let sort_label = if compact {
                    format!("⇅ {arrow}")
                } else {
                    format!("⇅ {} {arrow}", sort.label())
                };
                let sort_btn = ui
                    .add(egui::Button::new(sort_label).min_size(egui::vec2(sort_w, 0.0)))
                    .on_hover_note("Order both shelves by date added, price or artist");
                crate::ui::menu::dropdown(&sort_btn, 170.0, |m| {
                    for option in [VinylSort::Added, VinylSort::Price, VinylSort::Artist] {
                        if m.selectable(sort == option, option.label()) {
                            sort = option;
                            m.close();
                        }
                    }
                    m.separator();
                    let (asc_label, desc_label) = sort.direction_labels();
                    if m.selectable(!ascending, desc_label) {
                        ascending = false;
                        m.close();
                    }
                    if m.selectable(ascending, asc_label) {
                        ascending = true;
                        m.close();
                    }
                });
                self.vinyl_view_toggle(ui);
                // The wantlist watch: which wants your swept sellers stock
                // right now. Lives on the wantlist tab — it's a view of that
                // shelf — and wears the count of records in stock.
                if self.vinyl_tab == VinylTab::Shelf(VinylList::Wantlist) {
                    let n = self.watch_record_count();
                    let label = stock_label(&match (compact, n > 0) {
                        (true, true) => format!("{n}"),
                        (true, false) => String::new(),
                        (false, true) => format!("In stock ({n})"),
                        (false, false) => "In stock".to_string(),
                    });
                    let h = ui.spacing().interact_size.y;
                    if ui
                        .add_sized([stock_w, h], egui::SelectableLabel::new(self.show_watch, label))
                        .on_hover_note(
                            "Wantlist records for sale at your saved shops, \
                             grouped by shop so one order covers the most records \
                             (update a shop to refresh its stock)",
                        )
                        .clicked()
                    {
                        self.show_watch = !self.show_watch;
                    }
                }
            });
        }));
        // The row's trailing item spacing is part of the gap.
        ui.add_space(pad - ui.spacing().item_spacing.y);
        // The filters ride along with the sort: the set as left comes back
        // at launch.
        if sort != self.config.vinyl_sort
            || ascending != self.config.vinyl_sort_ascending
            || self.config.vinyl_view != view_before
            || self.vinyl_flt != self.config.vinyl_filters
        {
            self.config.vinyl_sort = sort;
            self.config.vinyl_sort_ascending = ascending;
            self.config.vinyl_filters = self.vinyl_flt.clone();
            self.save_config();
        }
        // The hairline itself, with no spacing of its own: the gap above is
        // `pad`, and the content below keeps the usual item spacing.
        ui.add(egui::Separator::default().spacing(0.0));

        if import_genredb {
            self.spawn_import_genredb(ctx.clone());
        }

        // Other people's crates get their own body: seller picker, sweep
        // controls and a virtualized card grid (see `sellers.rs`).
        if seller_mode {
            self.draw_sellers(ui, ctx, &query);
            return;
        }
        if graph_mode {
            let rect = ui.available_rect_before_wrap();
            self.graph_rect = rect;
            if let Some(act) = self.draw_graph(ui, rect, &query, graph::MapScope::Library) {
                self.apply_graph_act(act, ctx);
            }
            return;
        }

        if self.vinyl.is_empty() && self.wantlist.is_empty() {
            // The first sync is on its way: the top of the wall as ghosts,
            // not an empty state with a dead button.
            if busy && self.vinyl_syncing {
                ui.add_space(8.0);
                crate::ui::ghost_wall(ui, 42.0, 2, 2);
                return;
            }
            ui.centered_and_justified(|ui| {
                ui.vertical_centered(|ui| {
                    ui.heading("No vinyl synced yet");
                    ui.add_space(6.0);
                    ui.label("Pull your record collection and wantlist straight from Discogs");
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(
                            "Uses your Discogs token (set it in Settings). Records only — \
                             CDs and files in your collection are skipped.",
                        )
                        .weak(),
                    );
                    ui.add_space(14.0);
                    ui.add_enabled_ui(!busy, |ui| {
                        if ui
                            .add(egui::Button::new(
                                egui::RichText::new("  ↻ Sync from Discogs  ")
                                    .font(crate::ui::tokens::font::headline()),
                            ))
                            .clicked()
                        {
                            refresh = true;
                        }
                    });
                });
            });
            if refresh {
                self.spawn_refresh_vinyl(ctx.clone());
            }
            return;
        }

        // Snapshot what we render so the scroll closure doesn't borrow the record
        // lists while we read the cover cache. Kick off cover decodes up front
        // (the request is deduplicated, so doing it every frame is cheap).
        // Only the active tab's shelf is built: the other one isn't on screen.
        let tab = match self.vinyl_tab {
            VinylTab::Shelf(list) => list,
            // Unreachable: seller and graph modes returned above.
            VinylTab::Sellers | VinylTab::Graph => VinylList::Collection,
        };
        let recs = match tab {
            VinylList::Collection => &owned_recs,
            VinylList::Wantlist => &wanted_recs,
        };
        let cells = self.vinyl_cells(tab, recs, sort, ascending);
        for c in cells.iter() {
            if c.has_cover {
                self.request_vinyl_cover(c.key);
            }
        }
        // A cold shelf's covers come back from the decoder pool a few per
        // frame. Painted as they land, the wall fills in from the top left
        // over a dozen frames, a ripple rather than a page. So while any of
        // this shelf's covers are still in flight the wall is laid out but
        // painted invisibly, and shown in one go once they have all landed.
        // The hold is capped so a slow disk degrades to the old trickle
        // rather than a blank page; a warm cache (the usual case after the
        // first visit, since leaving the view keeps the textures) never holds.
        const REVEAL_HOLD: Duration = Duration::from_millis(400);
        let pending = cells.iter().any(|c| {
            c.has_cover && matches!(self.vinyl_covers.get(&c.key), Some(ThumbState::Loading))
        });
        let hold = if pending {
            let since = *self.vinyl_reveal_hold.get_or_insert_with(Instant::now);
            let holding = since.elapsed() < REVEAL_HOLD;
            if holding {
                ctx.request_repaint();
            }
            holding
        } else {
            self.vinyl_reveal_hold = None;
            false
        };

        ui.add_space(4.0);
        // What the user asked of a cell (jump to the catalog, or a list edit).
        // Applied after the grid so we don't mutate `self` mid-render.
        let mut action: Option<VinylGridAction> = None;
        // Keyboard on the shelf, with nothing over it to take the keys:
        // arrows and WASD move a cursor over the records, ⏎ opens the one
        // it is on and plays its first track. In the wall ↑ ↓ move by a row
        // of covers, ← → by one record; the list is one column. The first
        // press lands on the first record.
        self.vinyl_cursor_moved = false;
        if self.shelf_keys(ctx) && !cells.is_empty() && !crate::ui::field::wants_keyboard_input(ctx) {
            let cols: usize = if self.config.vinyl_view == "list" {
                1
            } else {
                ctx.data(|d| d.get_temp(Self::vinyl_grid_cols_id())).unwrap_or(1)
            };
            let (step, enter) = Self::shelf_key_step(ctx, cols);
            let at = self
                .vinyl_cursor
                .get(&tab)
                .and_then(|&id| cells.iter().position(|c| c.key == (tab, id)));
            if step != 0 {
                let last = cells.len() as isize - 1;
                let next = match at {
                    None => 0,
                    Some(i) => (i as isize + step).clamp(0, last),
                };
                self.vinyl_cursor.insert(tab, cells[next as usize].key.1);
                self.vinyl_cursor_moved = true;
            } else if enter {
                if let Some(i) = at {
                    action = Some(VinylGridAction::Play(cells[i].key));
                }
            }
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(4.0);
                if cells.is_empty() {
                    // The other tab's count decides the wording: with a search on,
                    // "no records match" only holds if neither shelf has a hit.
                    let other = match tab {
                        VinylList::Collection => wanted_recs.len(),
                        VinylList::Wantlist => owned_recs.len(),
                    };
                    // What's narrowing the view decides the wording: the search,
                    // the Filters popup, or both.
                    let active = self.vinyl_flt.active(false);
                    let what = match (query.is_empty(), active) {
                        (false, 0) => "that search",
                        (false, _) => "those filters",
                        (true, 1) => "that filter",
                        (true, _) => "those filters",
                    };
                    let filtering = !query.is_empty() || active > 0;
                    let msg = match (tab, filtering, other) {
                        (VinylList::Collection, false, _) => {
                            "Nothing in your Discogs collection yet.".to_string()
                        }
                        (VinylList::Wantlist, false, _) => {
                            "Nothing on your Discogs wantlist yet.".to_string()
                        }
                        (_, true, 0) => format!("No records match {what}."),
                        (VinylList::Collection, true, _) => {
                            format!("Nothing in your collection matches {what}.")
                        }
                        (VinylList::Wantlist, true, _) => {
                            format!("Nothing on your wantlist matches {what}.")
                        }
                    };
                    ui.label(egui::RichText::new(msg).weak());
                } else {
                    // The same cells drawn either way; the toggle in the toolbar
                    // is a layout choice, not a different view.
                    if hold {
                        ui.set_invisible();
                    }
                    let acted = if self.config.vinyl_view == "list" {
                        self.vinyl_rows(ui, &cells)
                    } else {
                        self.vinyl_grid(ui, &cells)
                    };
                    // The cursor card counts as hovered and so reports a
                    // warm; a key action already set above outranks it.
                    if let Some(a) = acted {
                        if action.is_none() || !matches!(a, VinylGridAction::Warm(_)) {
                            action = Some(a);
                        }
                    }
                }
                ui.add_space(8.0);
            });

        if refresh {
            self.spawn_refresh_vinyl(ctx.clone());
        }
        match action {
            Some(VinylGridAction::Goto(album, tracks)) => {
                self.jump_to_catalog_tracks(album, tracks)
            }
            Some(VinylGridAction::Move(key)) => {
                if let Some(record) = self.vinyl_record(key) {
                    self.request_vinyl_edit(
                        ctx.clone(),
                        VinylEdit::Move {
                            from: key.0,
                            record: Box::new(record),
                        },
                    );
                }
            }
            Some(VinylGridAction::Remove(key)) => {
                if let Some(record) = self.vinyl_record(key) {
                    self.request_vinyl_edit(
                        ctx.clone(),
                        VinylEdit::Remove {
                            list: key.0,
                            record: Box::new(record),
                        },
                    );
                }
            }
            Some(VinylGridAction::Open(key)) => {
                self.vinyl_cursor.insert(key.0, key.1);
                self.open_vinyl_sheet(key, ctx);
            }
            Some(VinylGridAction::Dig(key)) => {
                self.start_dig(key);
                self.show_dig_window();
            }
            Some(VinylGridAction::Warm(id)) => self.warm_release_detail(id),
            Some(VinylGridAction::Versions(key)) => self.open_versions(key, ctx),
            Some(VinylGridAction::Label(key)) => {
                if let Some(record) = self.vinyl_record(key) {
                    self.open_label_page(record.release_id, record.label);
                }
            }
            Some(VinylGridAction::Play(key)) => {
                // The tracklist may still be loading; the sheet starts playback
                // itself once it has one (see `pending_play`).
                self.vinyl_cursor.insert(key.0, key.1);
                self.open_vinyl_sheet(key, ctx);
                if let Some(sheet) = self.vinyl_sheet.as_mut() {
                    sheet.pending_play = true;
                }
            }
            None => {}
        }
    }

    /// Look up the cached record a grid cell stands for. `None` if the lists
    /// changed under the click (a sync landing mid-frame), in which case the
    /// action is simply dropped rather than applied to the wrong record.
    /// The cached row for one release in one list, found by *release* id. The
    /// record sheet can be open on a record it has no cache key for (one reached
    /// by a dig), so a list edit from there resolves the row this way instead.
    pub(crate) fn vinyl_record_in(&self, list: VinylList, release_id: u64) -> Option<VinylRecord> {
        let records = match list {
            VinylList::Collection => &self.vinyl,
            VinylList::Wantlist => &self.wantlist,
        };
        records.iter().find(|v| v.release_id == release_id).cloned()
    }

    pub(crate) fn vinyl_record(&self, (list, instance_id): VinylCoverKey) -> Option<VinylRecord> {
        let records = match list {
            VinylList::Collection => &self.vinyl,
            VinylList::Wantlist => &self.wantlist,
        };
        records
            .iter()
            .find(|r| r.instance_id == instance_id)
            .cloned()
    }

    /// Run a vinyl list edit, or park it for confirmation first when it would
    /// destroy a collection copy on Discogs — that copy's date added, rating and
    /// notes go with it, and Ordnung can't put them back.
    ///
    /// A collect on a record that's still wanted is parked too, for a different
    /// question: whether the want comes off now that the copy's arriving. Both
    /// answers are one edit (see [`CollectWanted`]), so the prompt decides
    /// which runs rather than tacking a second removal on afterwards.
    pub(crate) fn request_vinyl_edit(&mut self, ctx: egui::Context, edit: VinylEdit) {
        if edit.destroys_collection_copy() {
            self.confirm_vinyl_edit = Some(edit);
            return;
        }
        if let VinylEdit::Collect { release_id, label } = &edit {
            if let Some(record) = self.vinyl_record_in(VinylList::Wantlist, *release_id) {
                self.collect_wanted = Some(CollectWanted {
                    release_id: *release_id,
                    label: label.clone(),
                    record: Box::new(record),
                });
                return;
            }
        }
        self.spawn_vinyl_edit(ctx, edit);
    }

    /// Build the render-ready cells for one vinyl list: display strings resolved
    /// and catalog links looked up, so the grid closure never borrows the record
    /// lists themselves. Ordered by the view's current sort — the records arrive
    /// from the catalog in artist order, so that's what `Artist` falls back to.
    ///
    /// Records missing the sort field (never priced, or no date added) always
    /// sink to the end, in either direction: flipping to "cheapest first" should
    /// surface your cheapest *known* price, not a wall of unpriced sleeves.
    fn vinyl_cells(
        &self,
        list: VinylList,
        records: &[VinylRecord],
        sort: VinylSort,
        ascending: bool,
    ) -> Vec<VinylCell> {
        let mut cells = self.vinyl_cells_unsorted(list, records);
        sort_vinyl_cells(&mut cells, sort, ascending);
        cells
    }

    /// The cells for one list in catalog order (artist, then title), before the
    /// view's sort is applied.
    fn vinyl_cells_unsorted(&self, list: VinylList, records: &[VinylRecord]) -> Vec<VinylCell> {
        records
            .iter()
            .map(|v| {
                let sub = vinyl_sub(v);
                VinylCell {
                    key: (list, v.instance_id),
                    release_id: v.release_id,
                    title: if v.title.trim().is_empty() {
                        "Untitled".to_string()
                    } else {
                        v.title.clone()
                    },
                    artist: v.artist.clone(),
                    sub,
                    has_cover: v.has_cover,
                    linked: self
                        .vinyl_links
                        .get(&v.release_id)
                        .cloned()
                        .unwrap_or_default(),
                    also_in_other: match list {
                        VinylList::Collection => self.vinyl_wanted.contains(&v.release_id),
                        VinylList::Wantlist => self.vinyl_owned.contains(&v.release_id),
                    },
                    added: v.added.clone(),
                    price: v.price,
                    price_currency: v.price_currency.clone(),
                    notes: v.notes.clone(),
                }
            })
            .collect()
    }

    /// Paint one wrapping grid of vinyl covers. Returns whatever the user asked
    /// for by clicking a cell's badge or picking from its right-click menu, for
    /// the caller to apply after the frame's borrows are released.
    /// Whether the vinyl view's records own the single keys (arrows, WASD,
    /// ⏎): the view is up and nothing is drawn over it. A record sheet, the
    /// dig window, a dialog or a dropdown takes the keys instead, and the
    /// global ←→/A D seek yields to the records on the same test.
    pub(crate) fn shelf_keys(&self, ctx: &egui::Context) -> bool {
        self.view == LibraryView::Vinyl
            && self.vinyl_sheet.is_none()
            && !crate::ui::escape::pending(ctx)
            && !ctx.memory(|m| m.any_popup_open())
            && !ctx.is_context_menu_open()
    }

    /// Arrow/WASD/⏎ pressed this frame, consumed: `(rows, cols, enter)` as
    /// signed steps, with `cols` the width of one row of records. Shared
    /// by the shelves and the sellers' crates so both walk the same way.
    pub(crate) fn shelf_key_step(ctx: &egui::Context, cols: usize) -> (isize, bool) {
        let (up, down, left, right, enter) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
                    | i.consume_key(egui::Modifiers::NONE, egui::Key::W),
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
                    | i.consume_key(egui::Modifiers::NONE, egui::Key::S),
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)
                    | i.consume_key(egui::Modifiers::NONE, egui::Key::A),
                i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)
                    | i.consume_key(egui::Modifiers::NONE, egui::Key::D),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
            )
        });
        let step: isize = if down {
            cols as isize
        } else if up {
            -(cols as isize)
        } else if right {
            1
        } else if left {
            -1
        } else {
            0
        };
        (step, enter)
    }

    /// Where the wall leaves the column count it laid out with, so the
    /// keyboard's ↑ ↓ move by exactly one row of covers.
    fn vinyl_grid_cols_id() -> egui::Id {
        egui::Id::new("vinyl-grid-cols")
    }

    fn vinyl_grid(&self, ui: &mut egui::Ui, cells: &[VinylCell]) -> Option<VinylGridAction> {
        const GAP: f32 = crate::ui::cover::WALL_GAP;
        let (cols, cover_side) = crate::ui::cover::wall_fit(ui.available_width());
        ui.ctx()
            .data_mut(|d| d.insert_temp(Self::vinyl_grid_cols_id(), cols));

        // The record whose video is playing in the mini-player, so its cover
        // keeps a visible pause disc while the wall scrolls.
        let playing_key = self
            .vinyl_sheet
            .as_ref()
            .filter(|s| s.playing_video.is_some())
            .and_then(|s| s.key);

        let mut action: Option<VinylGridAction> = None;
        // Top-aligned wrapping rather than `horizontal_wrapped`: that helper
        // centres cells vertically in the row, and egui snaps only the first
        // cell of a row to the row's top — so any row taller than a cell left
        // the leading cover sitting higher than its neighbours.
        let wrap = egui::Layout::left_to_right(egui::Align::TOP).with_main_wrap(true);
        ui.with_layout(wrap, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(GAP, GAP);
            for c in cells {
                let tex = match self.vinyl_covers.get(&c.key) {
                    Some(ThumbState::Ready(Some(t))) => Some(t.clone()),
                    _ => None,
                };
                // One cell: cover icon + two caption lines, all clipped to the
                // cover width so long titles don't break the grid alignment.
                let release_url = format!("https://www.discogs.com/release/{}", c.release_id);
                ui.allocate_ui_with_layout(
                    egui::vec2(cover_side, cover_side + 42.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        // The caption hugs the cover. The cell inherits the
                        // wall's 14pt cell gap as its line spacing, and egui
                        // applies the spacing in force when a widget is
                        // *allocated* as the gap after it — so the tightening
                        // has to happen before the cover is placed, not after,
                        // or the title still floats a cell gap below it.
                        ui.spacing_mut().item_spacing.y = 4.0;
                        // The cover is a link to the release page on Discogs —
                        // click-sensing, with a hand cursor on hover.
                        let (rect, resp) = ui.allocate_exact_size(
                            egui::vec2(cover_side, cover_side),
                            egui::Sense::click(),
                        );
                        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                        // The keyboard cursor is a hover without the pointer.
                        let on_cursor = self.vinyl_cursor.get(&c.key.0) == Some(&c.key.1);
                        if on_cursor && self.vinyl_cursor_moved {
                            ui.scroll_to_rect(rect.expand(GAP), None);
                        }
                        // Both corner discs claim their hit areas here, before
                        // anything is painted, so every element below can read
                        // every hover state. Registering each at its point of use
                        // instead made the paint order matter: the play disc was
                        // drawn first and so could not see the dig disc's hover,
                        // and the cover's frame — drawn before either — could see
                        // neither.
                        const D: f32 = 30.0;
                        let disc = egui::Rect::from_min_size(
                            egui::pos2(rect.right() - D - 6.0, rect.bottom() - D - 6.0),
                            egui::vec2(D, D),
                        );
                        let hit = ui.interact(
                            disc,
                            ui.id().with(("vinyl-play", c.key)),
                            egui::Sense::click(),
                        );
                        let dig_rect = egui::Rect::from_min_size(
                            egui::pos2(disc.left() - D - 5.0, rect.bottom() - D - 6.0),
                            egui::vec2(D, D),
                        );
                        let dig_hit = ui.interact(
                            dig_rect,
                            ui.id().with(("vinyl-dig", c.key)),
                            egui::Sense::click(),
                        );
                        // The catalog badge is the card's third overlay button,
                        // so it registers here for the same reason.
                        let badge = (!c.linked.is_empty()).then(|| {
                            const B: f32 = 22.0;
                            let badge_rect = egui::Rect::from_min_size(
                                egui::pos2(rect.right() - B - 4.0, rect.top() + 4.0),
                                egui::vec2(B, B),
                            );
                            let badge = ui.interact(
                                badge_rect,
                                ui.id().with(("vinyl-cat", c.key)),
                                egui::Sense::click(),
                            );
                            (badge_rect, badge)
                        });
                        // Your own Discogs note on the record: a bubble in the
                        // cover's top-left corner, the note itself on hover.
                        // Hover only, so a click on it still opens the sheet.
                        let note = c.notes.as_deref().map(|note| {
                            let bubble = egui::Rect::from_min_size(
                                egui::pos2(rect.left() + 4.0, rect.top() + 4.0),
                                egui::vec2(22.0, 22.0),
                            );
                            let hit = ui.interact(
                                bubble,
                                ui.id().with(("vinyl-note", c.key)),
                                egui::Sense::hover(),
                            );
                            (bubble, hit, note)
                        });
                        let play_hovered = hit.hovered();
                        let dig_hovered = dig_hit.hovered();
                        let badge_hovered = badge.as_ref().is_some_and(|(_, b)| b.hovered());
                        let note_hovered = note.as_ref().is_some_and(|(_, h, _)| h.hovered());
                        // The discs sit on top of the cover, so pointing at one
                        // takes the hover away from it. Count the card as hovered
                        // whenever the pointer is on it at all, so the frame stays
                        // lit and the pair reveals and hides together.
                        let card_hovered = on_cursor
                            || resp.hovered()
                            || play_hovered
                            || dig_hovered
                            || badge_hovered
                            || note_hovered;
                        match &tex {
                            Some(h) => {
                                egui::Image::new(h)
                                    .fit_to_exact_size(egui::vec2(cover_side, cover_side))
                                    .rounding(egui::Rounding::same(6.0))
                                    .paint_at(ui, rect);
                            }
                            None => {
                                ui.painter().rect_filled(
                                    rect,
                                    egui::Rounding::same(6.0),
                                    egui::Color32::from_gray(34),
                                );
                                ui.painter().text(
                                    rect.center(),
                                    egui::Align2::CENTER_CENTER,
                                    "💿",
                                    crate::ui::tokens::font::display(),
                                    egui::Color32::from_gray(90),
                                );
                            }
                        }
                        // Subtle hover frame to signal the cover is clickable.
                        if card_hovered {
                            ui.painter().rect_stroke(
                                rect,
                                egui::Rounding::same(6.0),
                                egui::Stroke::new(2.0, crate::ui::tokens::color::PLAY),
                            );
                        }
                        // "In your catalog" badge: a small chip pinned to the
                        // top-right corner of records you already own a digital
                        // copy of. Sits on top of the cover and takes click
                        // priority so tapping it jumps to the catalog instead of
                        // opening Discogs.
                        let mut badge_clicked = false;
                        if let Some((badge_rect, badge)) = badge {
                            if catalog_badge(ui, badge_rect, badge, badge_hovered, c.linked.len()) {
                                badge_clicked = true;
                                action =
                                    Some(VinylGridAction::Goto(c.title.clone(), c.linked.clone()));
                            }
                        }
                        if let Some((bubble, hit, note)) = note {
                            note_bubble(ui, bubble, hit, note);
                        }
                        // Play disc, bottom-right: start the record. Shown while
                        // the pointer is anywhere on the card, so the wall stays a
                        // wall until you reach for it. Its hit area is claimed
                        // above every frame, not only while the disc is visible —
                        // gating that on the cover's hover made the disc vanish
                        // from under the cursor and dropped the click onto the
                        // cover behind it.
                        let mut play_clicked = false;
                        let playing_this = playing_key == Some(c.key);
                        if card_hovered || playing_this {
                            let bg = if play_hovered {
                                crate::ui::tokens::color::PLAY_HOVER
                            } else {
                                egui::Color32::from_black_alpha(190)
                            };
                            let fg = if play_hovered {
                                egui::Color32::from_gray(20)
                            } else {
                                egui::Color32::from_gray(240)
                            };
                            ui.painter().circle_filled(disc.center(), D / 2.0, bg);
                            let glyph = if playing_this { "❚❚" } else { "▶" };
                            ui.painter().text(
                                disc.center()
                                    + egui::vec2(if glyph == "▶" { 1.5 } else { 0.0 }, 0.0),
                                egui::Align2::CENTER_CENTER,
                                glyph,
                                egui::FontId::proportional(13.0),
                                fg,
                            );
                            let hit = hit.on_hover_cursor(egui::CursorIcon::PointingHand);
                            if hit.on_hover_note("Play this record").clicked() {
                                play_clicked = true;
                                action = Some(VinylGridAction::Play(c.key));
                            }
                        }
                        // Dig disc, left of the play disc: start a crate dig
                        // from this record. Same hover-reveal and same
                        // always-claimed hit area as the play disc above.
                        let mut dig_clicked = false;
                        if card_hovered {
                            let bg = if dig_hovered {
                                crate::ui::tokens::color::PLAY_HOVER
                            } else {
                                egui::Color32::from_black_alpha(190)
                            };
                            let fg = if dig_hovered {
                                egui::Color32::from_gray(20)
                            } else {
                                egui::Color32::from_gray(240)
                            };
                            ui.painter().circle_filled(dig_rect.center(), D / 2.0, bg);
                            ui.painter().text(
                                dig_rect.center(),
                                egui::Align2::CENTER_CENTER,
                                "🔍",
                                egui::FontId::proportional(14.0),
                                fg,
                            );
                            let dig_hit = dig_hit.on_hover_cursor(egui::CursorIcon::PointingHand);
                            if dig_hit
                                .on_hover_note(
                                    "Dig from here: records like this on Discogs that \
                                     aren't in your collection",
                                )
                                .clicked()
                            {
                                dig_clicked = true;
                                action = Some(VinylGridAction::Dig(c.key));
                            }
                        }
                        if card_hovered && action.is_none() {
                            action = Some(VinylGridAction::Warm(c.release_id));
                        }
                        let price_line = match c.price {
                            Some(p) => format!(
                                "\nFrom {} on Discogs",
                                format_price(p, c.price_currency.as_deref(), true)
                            ),
                            None => String::new(),
                        };
                        let tip = if c.sub.is_empty() {
                            format!(
                                "{}\n{}{price_line}\n\nShow the tracklist",
                                c.artist, c.title
                            )
                        } else {
                            format!(
                                "{}\n{}\n{}{price_line}\n\nShow the tracklist",
                                c.artist, c.title, c.sub
                            )
                        };
                        // The card's note shows only while the pointer is on
                        // the cover itself: egui keeps an open tooltip up
                        // anywhere inside its widget's rect, so it would ride
                        // over the corner marks' own notes.
                        let on_mark = note_hovered || badge_hovered || play_hovered || dig_hovered;
                        let resp = if on_mark { resp } else { resp.on_hover_note(tip) };
                        // The cover opens the record sheet — but not when the
                        // click landed on the catalog badge or the play disc
                        // layered above it. Discogs itself is one click further
                        // in, from the sheet or the menu below.
                        if resp.clicked() && !badge_clicked && !play_clicked && !dig_clicked {
                            action = Some(VinylGridAction::Open(c.key));
                        }
                        // Right-click: move this record between the two lists, or
                        // drop it. Both write straight to the user's Discogs
                        // account, so the wording says which list is which rather
                        // than a bare "Move".
                        crate::ui::menu::context(&resp, |ui| vinyl_cell_menu(ui, c, &release_url, &mut action));
                        ui.set_max_width(cover_side);
                        // Title and artist sit close: 2pt between the lines.
                        ui.spacing_mut().item_spacing.y = 2.0;
                        // Title doubles as the textual link to the release page,
                        // and keeps the whole line.
                        let title = ui
                            .add(
                                egui::Label::new(egui::RichText::new(&c.title).strong())
                                    .truncate()
                                    .sense(egui::Sense::click()),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                        if title.clicked() {
                            open_url(&release_url);
                        }
                        // The price, what the sort orders by, ends the artist
                        // line as a small green figure: the cover stays clean,
                        // and the artist yields it the room it needs before
                        // truncating. Absent until a sync has priced the record.
                        let price = c
                            .price
                            .map(|p| format_price(p, c.price_currency.as_deref(), false));
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = crate::ui::tokens::space::S2 + 1.0;
                            let price_font = crate::ui::tokens::font::callout();
                            let price_w = price.as_ref().map_or(0.0, |p| {
                                let galley = ui.painter().layout_no_wrap(
                                    p.clone(),
                                    price_font.clone(),
                                    crate::ui::tokens::color::GREEN,
                                );
                                galley.size().x + ui.spacing().item_spacing.x
                            });
                            ui.scope(|ui| {
                                ui.set_max_width(cover_side - price_w);
                                ui.add(egui::Label::new(egui::RichText::new(&c.artist).weak()).truncate());
                            });
                            if let Some(price) = price {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(price)
                                            .font(price_font)
                                            .color(crate::ui::tokens::color::GREEN),
                                    )
                                    .extend(),
                                );
                            }
                        });
                    },
                );
            }
        });
        action
    }

    /// Paint the shelf as compact rows: cover thumb, title and artist, the
    /// caption fields inline and the price on the right edge, where a column
    /// of them lines up for comparing. Same actions as the wall — a click
    /// opens the record sheet, the catalog badge jumps to your digital copy,
    /// and the right-click menu is shared with the grid cells.
    fn vinyl_rows(&self, ui: &mut egui::Ui, cells: &[VinylCell]) -> Option<VinylGridAction> {
        const THUMB: f32 = 44.0;
        const ROW_H: f32 = 54.0;
        /// Right-edge budget for the price column.
        const PRICE_W: f32 = 86.0;

        let mut action: Option<VinylGridAction> = None;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for c in cells {
                let avail = ui.available_width();
                let (rect, resp) =
                    ui.allocate_exact_size(egui::vec2(avail, ROW_H), egui::Sense::click());
                // The keyboard cursor is a hover without the pointer; a step
                // onto a row scrolled away brings it back first.
                let on_cursor = self.vinyl_cursor.get(&c.key.0) == Some(&c.key.1);
                if on_cursor && self.vinyl_cursor_moved {
                    ui.scroll_to_rect(rect, None);
                }
                // Rows scrolled out of view still reserve their space (so the
                // scrollbar is honest) but skip painting and interaction.
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                if resp.hovered() || on_cursor {
                    ui.painter().rect_filled(
                        rect,
                        egui::Rounding::same(6.0),
                        crate::ui::tokens::color::surface(),
                    );
                }
                // Hairline under each row, inset past the thumb so the covers
                // read as their own column.
                ui.painter().line_segment(
                    [
                        egui::pos2(rect.left() + THUMB + 14.0, rect.bottom()),
                        egui::pos2(rect.right(), rect.bottom()),
                    ],
                    egui::Stroke::new(1.0, egui::Color32::from_gray(38)),
                );
                let thumb_rect = egui::Rect::from_min_size(
                    egui::pos2(rect.left() + 4.0, rect.center().y - THUMB / 2.0),
                    egui::vec2(THUMB, THUMB),
                );
                match self.vinyl_covers.get(&c.key) {
                    Some(ThumbState::Ready(Some(t))) => {
                        egui::Image::new(t)
                            .fit_to_exact_size(egui::vec2(THUMB, THUMB))
                            .rounding(egui::Rounding::same(4.0))
                            .paint_at(ui, thumb_rect);
                    }
                    _ => {
                        ui.painter().rect_filled(
                            thumb_rect,
                            egui::Rounding::same(4.0),
                            egui::Color32::from_gray(34),
                        );
                        ui.painter().text(
                            thumb_rect.center(),
                            egui::Align2::CENTER_CENTER,
                            "💿",
                            egui::FontId::proportional(18.0),
                            egui::Color32::from_gray(90),
                        );
                    }
                }
                // Catalog badge, left of the price: same jump as the wall's
                // corner chip. Claimed via `interact` so it wins its click
                // over the row underneath.
                let mut badge_clicked = false;
                let mut right_edge = rect.right() - PRICE_W;
                if !c.linked.is_empty() {
                    const B: f32 = 22.0;
                    let badge_rect = egui::Rect::from_center_size(
                        egui::pos2(right_edge - B / 2.0, rect.center().y),
                        egui::vec2(B, B),
                    );
                    right_edge = badge_rect.left() - 8.0;
                    let badge = ui.interact(
                        badge_rect,
                        ui.id().with(("vinyl-row-cat", c.key)),
                        egui::Sense::click(),
                    );
                    let hovered = badge.hovered();
                    if catalog_badge(ui, badge_rect, badge, hovered, c.linked.len()) {
                        badge_clicked = true;
                        action = Some(VinylGridAction::Goto(c.title.clone(), c.linked.clone()));
                    }
                }
                // Your Discogs note, left of the badge: the wall's bubble.
                if let Some(note) = c.notes.as_deref() {
                    const B: f32 = 22.0;
                    let bubble = egui::Rect::from_center_size(
                        egui::pos2(right_edge - B / 2.0, rect.center().y),
                        egui::vec2(B, B),
                    );
                    right_edge = bubble.left() - 8.0;
                    let hit = ui.interact(
                        bubble,
                        ui.id().with(("vinyl-row-note", c.key)),
                        egui::Sense::hover(),
                    );
                    note_bubble(ui, bubble, hit, note);
                }
                // Price, right-aligned so the column scans. Same "what the
                // sort orders by" role as the wall's corner chip.
                if let Some(p) = c.price {
                    ui.painter().text(
                        egui::pos2(rect.right() - 10.0, rect.center().y),
                        egui::Align2::RIGHT_CENTER,
                        format_price(p, c.price_currency.as_deref(), false),
                        crate::ui::tokens::font::callout(),
                        crate::ui::tokens::color::POSITIVE,
                    );
                }
                // Title over artist · year · format, truncated to the space
                // between the thumb and the price column.
                let text_rect = egui::Rect::from_min_max(
                    egui::pos2(thumb_rect.right() + 10.0, rect.top() + 8.0),
                    egui::pos2(right_edge - 6.0, rect.bottom() - 6.0),
                );
                let mut text_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(text_rect)
                        .layout(egui::Layout::top_down(egui::Align::Min))
                        .id_salt(("vinyl-row-text", c.key)),
                );
                text_ui.spacing_mut().item_spacing.y = 1.0;
                text_ui.add(egui::Label::new(egui::RichText::new(&c.title).strong()).truncate());
                let line2 = if c.sub.is_empty() {
                    c.artist.clone()
                } else {
                    format!("{} · {}", c.artist, c.sub)
                };
                text_ui.add(egui::Label::new(egui::RichText::new(line2).weak()).truncate());

                let release_url = format!("https://www.discogs.com/release/{}", c.release_id);
                if resp.clicked() && !badge_clicked {
                    action = Some(VinylGridAction::Open(c.key));
                }
                crate::ui::menu::context(&resp, |ui| vinyl_cell_menu(ui, c, &release_url, &mut action));
            }
        });
        action
    }

    /// Jump from the vinyl grid into the catalog: show the full library narrowed
    /// to this release's album (so only its songs are listed), then select and
    /// reveal the linked `tracks`. `release_title` is the Discogs title, used as
    /// a fallback. The table scrolls to and highlights the first track next frame.
    pub(crate) fn jump_to_catalog_tracks(&mut self, release_title: String, tracks: Vec<Id>) {
        if tracks.is_empty() {
            return;
        }
        // Filter by the linked track's *own* album text, not the Discogs release
        // title — they can differ (the track may keep its original album tag),
        // and filtering by a title the track doesn't carry would hide it. Fall
        // back to the release title only when the track has no album.
        let album = Catalog::open(&self.db_path)
            .ok()
            .and_then(|c| c.get_track(tracks[0]).ok())
            .and_then(|t| t.tags.album)
            .filter(|a| !a.trim().is_empty())
            .unwrap_or(release_title);

        self.view = LibraryView::Library;
        self.filter = album;
        self.col_filters.clear();
        // Rebuild the (now filtered) Library rows first; `reload` prunes the
        // selection to live rows, so seed the selection *after* it.
        self.reload();
        self.selection = tracks.iter().copied().collect();
        self.selected = tracks.first().copied();
        self.select_anchor = self.selected;
        self.scroll_to_track = self.selected;
        self.refresh_selected();
    }

    pub(crate) fn draw_missing(&mut self, ui: &mut egui::Ui) {
        // Snapshot what we draw so the egui closures don't borrow `self` (needed
        // mutably afterwards to apply actions).
        struct MissingView {
            id: Id,
            title: String,
            path: PathBuf,
        }
        let items: Vec<MissingView> = self
            .missing_list
            .iter()
            .map(|t| MissingView {
                id: t.id,
                title: format!(
                    "{} — {}",
                    t.tags.artist.as_deref().unwrap_or("—"),
                    t.tags.title.as_deref().unwrap_or("—"),
                ),
                path: PathBuf::from(&t.source_path),
            })
            .collect();
        let all_ids: Vec<Id> = items.iter().map(|m| m.id).collect();

        let mut relocate = false;
        let mut recompute = false;
        let mut remove_one: Option<Id> = None;
        let mut remove_all = false;
        // The tab the user clicked in the shared Library Health header, applied
        // after the layout closure releases its borrow of `self`.
        let mut switch_tab = None;
        // The same count the Duplicates view shows, so the tab is the same
        // width on both: it only goes quiet while a scan is pending.
        let dup_count = (!self.dup_dirty && !self.dup_loading).then(|| self.dup_groups.len());

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            switch_tab = health_tabs(ui, &self.view, dup_count, self.missing_count);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // The inspector's pull tab overlays this corner: start left of it.
                ui.add_space(crate::app::INSPECTOR_TAB_W + crate::ui::tokens::space::S2);
                if ui
                    .button("↻ Rescan")
                    .on_hover_note("Re-scan disk for tracks whose source file is gone")
                    .clicked()
                {
                    recompute = true;
                }
                if !items.is_empty()
                    && ui
                        .add(
                            egui::Button::new(crate::ui::icon_text(
                                named(icons::LINK),
                                "Find moved files…",
                                crate::ui::tokens::font::body(),
                            ))
                            .fill(egui::Color32::from_rgb(150, 90, 40)),
                        )
                        .on_hover_note(
                            "Search a folder and repoint matches in the catalog. \
                             Files are never modified.",
                        )
                        .clicked()
                {
                    relocate = true;
                }
            });
        });

        // Switching tabs swaps the whole body, so stop drawing this one's.
        if let Some(tab) = switch_tab {
            self.open_health_tab(tab, ui.ctx());
            return;
        }

        if items.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.heading("Nothing missing");
                ui.label("Every track's source file is present on disk");
            });
            if recompute {
                self.reload();
            }
            return;
        }

        ui.label(
            egui::RichText::new(format!(
                "No file on disk for {}. Relocate the ones you've \
                 moved, or remove the rest — removal only drops the catalog entry (and any \
                 playlist/analysis links); your files are never touched.",
                util::count(items.len(), "track")
            ))
            .weak(),
        );
        ui.separator();

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for m in &items {
                    ui.horizontal(|ui| {
                        if ui
                            .button("Remove")
                            .on_hover_note("Remove this entry from the catalog")
                            .clicked()
                        {
                            remove_one = Some(m.id);
                        }
                        ui.label(egui::RichText::new(&m.title).strong());
                    });
                    ui.label(
                        egui::RichText::new(m.path.display().to_string())
                            .monospace()
                            .weak(),
                    );
                    ui.add_space(4.0);
                }
            });

        ui.separator();
        if ui
            .button(format!("Remove all {}", all_ids.len()))
            .on_hover_note("Remove all missing entries from the catalog")
            .clicked()
        {
            remove_all = true;
        }

        // Apply the non-modal actions.
        if relocate {
            self.open_panel(crate::pick::Panel::Folder, crate::pick::Then::Relocate);
        }
        if let Some(id) = remove_one {
            self.missing_pending_remove = Some(vec![id]);
        }
        if remove_all {
            self.missing_pending_remove = Some(all_ids);
        }

        // Confirmation modal for a staged removal. Drops the catalog rows (files are
        // already gone), then recomputes so the list updates.
        if let Some(ids) = self.missing_pending_remove.clone() {
            let n = ids.len();
            let mut close = false;
            let mut stays = true;
            crate::ui::window::Window::new("Remove missing tracks")
                .dismiss_on_escape(&mut stays)
                .show(ui.ctx(), |ui| {
                    ui.label(format!(
                        "Remove {n} missing track{} from the catalog? Their source file{} \
                         already gone — this only deletes the catalog entr{} (and any \
                         playlist/analysis links). No files on disk are touched.",
                        if n == 1 { "" } else { "s" },
                        if n == 1 { " is" } else { "s are" },
                        if n == 1 { "y" } else { "ies" },
                    ));
                    ui.add_space(6.0);
                    match choices(
                        ui,
                        &[Choice::cancel("Cancel"), Choice::danger(format!("Remove {n}"))],
                    ) {
                        Some(0) => close = true,
                        Some(_) => {
                            match Catalog::open(&self.db_path) {
                                Ok(c) => match c.delete_tracks(&ids) {
                                    Ok(removed) => {
                                        self.status = format!(
                                            "Removed {} from the catalog.",
                                            util::count(removed, "missing track")
                                        );
                                        recompute = true;
                                    }
                                    Err(e) => self.status = format!("Couldn't remove: {e}"),
                                },
                                Err(e) => self.status = format!("Couldn't open catalog: {e}"),
                            }
                            close = true;
                        }
                        None => {}
                    }
                });
            if close || !stays {
                self.missing_pending_remove = None;
            }
        }

        if recompute {
            self.reload();
        }
    }

    /// Unmount a volume: the eject mark on its tab in the sidebar's source
    /// strip (and the rail tile's context menu). Handed to diskutil on a
    /// worker, since it can take seconds, and its actual outcome reported:
    /// an eject refused because a file is open would otherwise look like a
    /// dead button. On success the sidebar poll notices the volume disappear
    /// and the view drops back to the Library.
    pub(crate) fn eject_usb(&mut self, ctx: &egui::Context, vol: &Path) {
        let name = vol
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| vol.display().to_string());
        // Between two file copies nothing holds the volume open, so an eject
        // mid-export would succeed and the exporter would carry on writing
        // into an empty /Volumes/<name> on the boot disk.
        if self.export_running_to.as_deref() == Some(vol) {
            self.fail(format!("Still writing to {name}. Wait for the job to finish, or cancel it, before ejecting."));
            return;
        }
        // The plug-in analysis holds the stick's files open; let it go first.
        if let Some(c) = &self.usb_analysis_cancel {
            c.store(true, Ordering::Relaxed);
        }
        let vol = vol.to_path_buf();
        let n = name.clone();
        self.usb_eject_rx = Some(util::spawn_oneshot(ctx, move || {
            match std::process::Command::new("diskutil")
                .arg("eject")
                .arg(&vol)
                .output()
            {
                Ok(o) if o.status.success() => format!("Ejected {n}. Safe to unplug."),
                Ok(o) => {
                    // diskutil writes some refusals to stdout, not stderr.
                    let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
                    let err = if err.is_empty() {
                        String::from_utf8_lossy(&o.stdout).trim().to_string()
                    } else {
                        err
                    };
                    // Translate diskutil's jargon ("dissented by PID 501")
                    // into something actionable, asking lsof which apps
                    // actually hold files open on the drive.
                    eject_failure_message(&n, &err, &volume_users(&vol))
                }
                Err(e) => format!("Couldn't eject {n}: {e}"),
            }
        }));
        self.status = format!("Ejecting {name}…");
    }

    /// The USB device view: every audio file on the mounted volume, scanned
    /// straight off the device (nothing here touches the catalog). A row click
    /// opens direct tag editing — Save writes to the file on the stick. When
    /// the volume is a rekordbox export, a banner warns that players read
    /// export.pdb/ANLZ, not file tags, so direct edits desync until re-export.
    pub(crate) fn draw_usb(&mut self, ui: &mut egui::Ui) {
        // The same filter bar the library draws above its table (it already
        // narrows `usb_rows`). The sidebar tab names the device, and its
        // right-click menu holds the device actions (`usb_volume_menu`).
        self.draw_table_filter_bar(ui);

        if self.usb_loading {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.spinner();
                ui.label("Scanning device…");
            });
            return;
        }
        if self.usb_tracks.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.heading("No audio files");
                ui.label("Nothing playable was found on this volume");
            });
            return;
        }
        if self.rows.is_empty() {
            // The playlist resolved to nothing (files missing from /Contents)
            // or the search filter hid every row.
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.heading("No tracks to show");
                ui.label(if self.filter.trim().is_empty() {
                    "This playlist's files weren't found on the device."
                } else {
                    "Nothing on this device matches the search."
                });
            });
            return;
        }

        // ── Track table ──────────────────────────────────────────────────
        // The same table as the library — sorting, filters, per-row play,
        // ⌥-drag file drag-out — fed by `usb_rows` (built in `reload`).
        egui::CentralPanel::default()
            .frame(egui::Frame::none())
            .show_inside(ui, |ui| self.draw_table(ui));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cell carrying only what the sort reads.
    fn cell(artist: &str, added: Option<&str>, price: Option<f64>) -> VinylCell {
        VinylCell {
            key: (VinylList::Collection, 1),
            release_id: 1,
            title: String::new(),
            artist: artist.into(),
            sub: String::new(),
            has_cover: false,
            notes: None,
            linked: Vec::new(),
            also_in_other: false,
            added: added.map(str::to_string),
            price,
            price_currency: price.map(|_| "USD".to_string()),
        }
    }

    fn artists(cells: &[VinylCell]) -> Vec<&str> {
        cells.iter().map(|c| c.artist.as_str()).collect()
    }

    /// The grid arrives in artist order, so `Artist` only flips it.
    #[test]
    fn artist_sort_keeps_catalog_order_and_reverses_it() {
        let mut cells = vec![cell("A", None, None), cell("B", None, None)];
        sort_vinyl_cells(&mut cells, VinylSort::Artist, true);
        assert_eq!(artists(&cells), ["A", "B"]);
        sort_vinyl_cells(&mut cells, VinylSort::Artist, false);
        assert_eq!(artists(&cells), ["B", "A"]);
    }

    #[test]
    fn added_sorts_by_discogs_date_in_both_directions() {
        let build = || {
            vec![
                cell("mid", Some("2022-06-01T00:00:00-07:00"), None),
                cell("newest", Some("2024-01-02T00:00:00-08:00"), None),
                cell("oldest", Some("2019-03-04T00:00:00-08:00"), None),
            ]
        };
        let mut cells = build();
        sort_vinyl_cells(&mut cells, VinylSort::Added, false);
        assert_eq!(artists(&cells), ["newest", "mid", "oldest"]);
        let mut cells = build();
        sort_vinyl_cells(&mut cells, VinylSort::Added, true);
        assert_eq!(artists(&cells), ["oldest", "mid", "newest"]);
    }

    #[test]
    fn price_sorts_by_value_in_both_directions() {
        let build = || {
            vec![
                cell("mid", None, Some(16.09)),
                cell("dear", None, Some(120.0)),
                cell("cheap", None, Some(5.03)),
            ]
        };
        let mut cells = build();
        sort_vinyl_cells(&mut cells, VinylSort::Price, false);
        assert_eq!(artists(&cells), ["dear", "mid", "cheap"]);
        let mut cells = build();
        sort_vinyl_cells(&mut cells, VinylSort::Price, true);
        assert_eq!(artists(&cells), ["cheap", "mid", "dear"]);
    }

    /// Records with nothing to sort on sink to the bottom either way — otherwise
    /// "cheapest first" would open on a page of never-priced sleeves.
    #[test]
    fn records_missing_the_sort_field_sink_to_the_end() {
        for ascending in [true, false] {
            let mut cells = vec![
                cell("unpriced", None, None),
                cell("priced", None, Some(9.0)),
            ];
            sort_vinyl_cells(&mut cells, VinylSort::Price, ascending);
            assert_eq!(artists(&cells), ["priced", "unpriced"]);

            let mut cells = vec![
                cell("undated", None, None),
                cell("dated", Some("2020"), None),
            ];
            sort_vinyl_cells(&mut cells, VinylSort::Added, ascending);
            assert_eq!(artists(&cells), ["dated", "undated"]);
        }
    }

    #[test]
    fn prices_render_with_a_symbol_when_the_currency_has_one() {
        assert_eq!(format_price(24.4, Some("USD"), false), "$24");
        assert_eq!(format_price(24.4, Some("USD"), true), "$24.40");
        assert_eq!(format_price(9.5, Some("EUR"), true), "€9.50");
        assert_eq!(format_price(9.5, Some("SEK"), true), "9.50 SEK");
        assert_eq!(format_price(9.5, None, true), "9.50");
    }
}

/// One place the toolbar's arrows step between: the view and the vinyl
/// tab, and the record sheet open over them, if any, with the pane it
/// showed and the run on that pane. Opening a record from a run, then
/// another, then its label's run are three places, each a step back.
#[derive(Clone, PartialEq)]
pub(crate) struct Place {
    pub view: LibraryView,
    pub tab: VinylTab,
    pub sheet: Option<SheetPlace>,
}

/// The record sheet part of a [`Place`]. Its identity is the record, the
/// pane and the run shown; the rest is what reopening the sheet needs and
/// is left out of the comparison (the title changes when the detail lands).
#[derive(Clone)]
pub(crate) struct SheetPlace {
    pub release_id: u64,
    pub pane: SheetPane,
    /// The run on the Run pane, by thread and name: a label run's id is 0
    /// until it resolves, so the name is what identifies it.
    pub run: Option<(discogs::BrowseThread, String)>,
    pub run_id: u64,
    pub key: Option<VinylCoverKey>,
    pub artist: String,
    pub title: String,
    pub sub: String,
    pub cover_url: Option<String>,
}

impl PartialEq for SheetPlace {
    fn eq(&self, o: &Self) -> bool {
        self.release_id == o.release_id && self.pane == o.pane && self.run == o.run
    }
}
