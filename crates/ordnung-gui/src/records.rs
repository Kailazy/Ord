//! Looking up records that aren't yours yet — the Discogs half of the search box.
//!
//! The search box has always answered "what do I have?", over the digital
//! catalog and the cached collection/wantlist (`search_box.rs`). This adds the
//! other question a digger asks — "what exists?" — by pointing the same box at
//! Discogs's release database.
//!
//! The two are deliberately separate *lanes* of one popup, not one blended
//! list: the library's hits on top, these under a labelled rule. Blending
//! them would leave the user unsure whether an absent record means "you don't
//! own it" or "it isn't there"; stacked, both answers are on screen at once,
//! and the library lane stays entirely offline and instant while this one
//! rides its own longer debounce.
//!
//! Responsiveness is the design constraint, because Discogs is a blocking API
//! paced at ~1 request/1.1s (`MIN_API_INTERVAL`). Three things keep the UI from
//! ever waiting on it:
//!
//! - **The fetch is off the UI thread.** One-shot `thread::spawn` + `mpsc`,
//!   polled with `try_recv`, exactly as `dig.rs` does. The frame never blocks.
//! - **Stale answers are dropped.** Each request carries the `generation` it was
//!   issued for; a reply whose generation isn't current is discarded, so a slow
//!   response for "met" can't overwrite the results for "metro area".
//! - **Repeat queries never hit the network.** Answered queries are memoised in
//!   `record_cache`, so backspacing to a previous query is instant.
//!
//! Per `ordnung-architecture`, the search itself lives in
//! `ordnung_core::discogs::search_records`; this module is state, threading and
//! presentation only.

use super::*;
use crate::search_box::clipped_line;
use crate::ui::tokens::{color, radius, space};
use ordnung_core::discogs::{self, BrowseThread, RecordHit, RunHit};
use std::thread;

/// How long the box waits after the last keystroke before asking Discogs.
///
/// Much longer than the local `SEARCH_DEBOUNCE` (150ms) on purpose: a local
/// query is a bounded SQL prefilter, while this one is a rate-limited network
/// round trip. 450ms is past the pause that ends a typed word, so a normal
/// typist spends one request per query rather than one per keystroke.
pub(crate) const RECORD_DEBOUNCE: Duration = Duration::from_millis(450);

/// How many results one lookup asks Discogs for. Only [`RECORD_HITS_SHOWN`] are
/// ever drawn, but the extras cost nothing (one request either way) and cover
/// the case where the first few are dropped as unusable.
const RECORD_PER_PAGE: u32 = 25;

/// How many results the lane shows. Three, with the total count in the footer
/// standing in for the rest — a lookup popup is a quick answer, not a browser,
/// and the lane sits under up to five library hits, so three tall rows keep
/// the whole popup on a laptop's screen where five would run off it.
const RECORD_HITS_SHOWN: usize = 3;

/// The lane's header colour: a green of the accent's weight, so "out on
/// Discogs" reads as the peer of the accent-blue "yours" above it. Not
/// `color::GREEN`, a status hue tuned for small marks that glares as text.
const LANE_DISCOGS: egui::Color32 = egui::Color32::from_rgb(58, 158, 92);

/// How many artists, and then labels, one lookup asks for. A few more than
/// are shown, so a row Discogs returns blank doesn't leave a gap.
const RUN_PER_PAGE: u32 = 8;

/// How many chips each band under the records (artists, labels) shows at
/// most. Fewer still fit the width when names run long; the rest are simply
/// not drawn.
const RUN_HITS_SHOWN: usize = 4;

/// A band's height (the chips sit centred in it) and how wide a
/// name may run before it's truncated.
const BAND_H: f32 = crate::ui::chip::H + 2.0 * space::S2 + 4.0;
const CHIP_NAME_MAX_W: f32 = 150.0;

/// Cap on the memoised query cache. Small: entries are only worth keeping for
/// the backspace-and-retype case within a session.
const RECORD_CACHE_MAX: usize = 32;

/// Height of one result row and the cover square inside it.
///
/// Considerably taller than a library hit row: a lookup result is four stacked
/// lines (format eyebrow, title, artist, year · country) against a large cover,
/// which is what makes a list of near-identical pressings scannable. With only
/// [`RECORD_HITS_SHOWN`] rows on screen there's room to spend on it.
const ROW_H: f32 = 84.0;
const ROW_COVER_PX: f32 = 68.0;

/// Hit radius of the two membership buttons on the right of each row; the
/// mark inside is drawn at the shared `icon::SHELF_R`.
const LIST_BTN_R: f32 = 9.0;

/// Motion for a row's hover wash and the cover fading in.
const ROW_HIGHLIGHT_ANIM: f32 = 0.11;
const COVER_FADE_ANIM: f32 = 0.22;

/// Where a lookup stands, as far as the popup needs to know.
///
/// `Idle` and `Done(empty)` are deliberately different states: one means "we
/// haven't asked", the other "we asked and Discogs has nothing", and a lookup UI
/// that conflates them leaves the user unsure whether to wait.
#[derive(Clone, Debug)]
pub(crate) enum RecordSearch {
    /// Nothing typed, or the query is still inside the debounce window.
    Idle,
    /// A request is in flight. Carries the query so the same one isn't
    /// asked twice.
    Loading(String),
    /// Results for the query, possibly empty.
    Done {
        /// The query these answer, so a follow-up (the name lookup) can be
        /// matched to the rows it belongs under.
        query: String,
        hits: Vec<RecordHit>,
        /// Total matches Discogs reports, which is usually far more than the
        /// page we fetched — worth saying so the count doesn't read as "that's
        /// all there is".
        items: u32,
        /// The artists and labels the same words name, which arrive a beat
        /// after the records — see [`RunLookup`].
        runs: RunLookup,
    },
    /// The lookup failed. Carries a plain-language reason.
    Failed(String),
}

/// The name half of a Discogs lookup: the artists, then the labels.
///
/// A typed name means more than one thing on Discogs — records with those
/// words in the title, and artists or labels called that — and the latter are
/// a different kind of answer: a door onto a whole run rather than one record.
/// All are asked for, but *in turn*, on one worker, records first. The API is
/// paced at one request a second process-wide, so asking for names first would
/// hold the records back on every keystroke; asking after costs the records
/// nothing, and the artists, then the labels, join the popup below them as
/// they land.
#[derive(Clone, Debug)]
pub(crate) enum RunLookup {
    /// Still on its way (or lost — a failed name lookup is treated as "none";
    /// records are the primary answer and shouldn't fail on account of it).
    Pending,
    /// The artists, then the labels once they land.
    Ready(Vec<RunHit>),
}

/// One answered query, as memoised in `record_cache`. `runs` is `None` until
/// the whole name half has landed (the user may type on before it does); a
/// cache hit then re-asks for just that half.
#[derive(Clone, Debug)]
pub(crate) struct CachedLookup {
    pub(crate) hits: Vec<RecordHit>,
    pub(crate) items: u32,
    pub(crate) runs: Option<Vec<RunHit>>,
}

/// What a worker handed back — the halves of a lookup arrive separately.
pub(crate) enum FetchedAnswer {
    Records(std::result::Result<(Vec<RecordHit>, u32), String>),
    /// The names found so far: the artists alone, then (`done`) artists and
    /// labels.
    Runs { hits: Vec<RunHit>, done: bool },
}

/// A finished lookup, handed back from the worker thread.
pub(crate) struct RecordFetched {
    /// Which request this answers. Compared against `record_generation` to drop
    /// replies for queries the user has already typed past.
    pub(crate) generation: u64,
    pub(crate) query: String,
    pub(crate) answer: FetchedAnswer,
}

/// One row of the Discogs list the user can open: a record, or an artist or
/// label.
///
/// The keyboard cursor runs over one flat index — the record rows, then the
/// artist chips, then the label chips — so this is what "the thing at
/// position `i`" is.
#[derive(Clone, Debug)]
pub(crate) enum Pick {
    Record(RecordHit),
    Run(RunHit),
}

impl App {
    /// Drop the lookup and any in-flight request's claim on the UI. The
    /// generation bump means a reply still on its way is ignored on arrival.
    pub(crate) fn reset_record_search(&mut self) {
        self.record_generation += 1;
        self.record_search = RecordSearch::Idle;
    }

    /// Kick off a Discogs lookup for the current query, unless the answer is
    /// already known.
    ///
    /// Called from the debounce tick and from the row actions that fill the
    /// box. Safe to call repeatedly: an unchanged query that's already loading
    /// or already answered from cache costs nothing.
    pub(crate) fn start_record_search(&mut self) {
        let q = self.search_query.trim().to_string();
        // One character names nothing on Discogs and costs a request; the lane
        // waits for a second one.
        if q.chars().count() < 2 {
            self.reset_record_search();
            return;
        }
        // Already answered this exact query in this session: show it now and
        // spend no request. This is what makes backspacing feel instant.
        if let Some(cached) = self.record_cache.get(&q).cloned() {
            // Both halves known — or the name half already on its way for this
            // very query (the lane shows it and the cache doesn't hold it
            // whole yet), which a second worker would only duplicate.
            if cached.runs.is_none()
                && matches!(&self.record_search, RecordSearch::Done { query, .. } if *query == q)
            {
                return;
            }
            self.record_search = RecordSearch::Done {
                query: q.clone(),
                hits: cached.hits,
                items: cached.items,
                runs: match &cached.runs {
                    Some(a) => RunLookup::Ready(a.clone()),
                    None => RunLookup::Pending,
                },
            };
            if cached.runs.is_none() {
                self.spawn_record_worker(q, false);
            }
            return;
        }
        // Already waiting on this same query — don't stack a second request on
        // top of it.
        if matches!(&self.record_search, RecordSearch::Loading(inflight) if inflight == &q) {
            return;
        }
        // No token: the lane stays out, rather than pointing at Settings under
        // every library search.
        if self.discogs_token().trim().is_empty() {
            self.reset_record_search();
            return;
        }
        self.record_search = RecordSearch::Loading(q.clone());
        self.spawn_record_worker(q, true);
    }

    /// Start the worker for one query. With `records` it asks for the record
    /// page first and the artists and labels after; without, only the name half (the
    /// records are already on screen from the cache). Bumps the generation, so
    /// anything still in flight for an earlier call is dropped on arrival.
    fn spawn_record_worker(&mut self, query: String, records: bool) {
        let token = self.discogs_token();
        if token.trim().is_empty() {
            return;
        }
        self.record_generation += 1;
        let generation = self.record_generation;
        let (tx, ctx) = (self.record_tx.clone(), self.egui_ctx.clone());
        thread::spawn(move || {
            let client = discogs::Client::new(token);
            if records {
                let result = client
                    .search_records(&query, 1, RECORD_PER_PAGE)
                    .map(|page| (page.hits, page.items))
                    .map_err(|e| e.to_string());
                let failed = result.is_err();
                let _ = tx.send(RecordFetched {
                    generation,
                    query: query.clone(),
                    answer: FetchedAnswer::Records(result),
                });
                ctx.request_repaint();
                // No point asking the second question when the first got no
                // answer — the same outage answers both.
                if failed {
                    return;
                }
            }
            // A failed name lookup is "none": the records are already up, and
            // an error line under them would say more than it's worth. Artists
            // show as soon as they land; labels join them a paced beat later.
            let mut hits = Vec::new();
            for (thread, done) in [(BrowseThread::Artist, false), (BrowseThread::Label, true)] {
                hits.extend(client.search_runs(thread, &query, RUN_PER_PAGE).unwrap_or_default());
                let _ = tx.send(RecordFetched {
                    generation,
                    query: query.clone(),
                    answer: FetchedAnswer::Runs { hits: hits.clone(), done },
                });
                ctx.request_repaint();
            }
        });
    }

    /// Drain finished lookups. Called each frame beside the other polls.
    pub(crate) fn poll_records(&mut self) {
        while let Ok(msg) = self.record_rx.try_recv() {
            // The user has typed on since this went out — the answer is about a
            // query they're no longer asking.
            if msg.generation != self.record_generation {
                continue;
            }
            match msg.answer {
                FetchedAnswer::Records(Ok((hits, items))) => {
                    if self.record_cache.len() >= RECORD_CACHE_MAX {
                        self.record_cache.clear();
                    }
                    self.record_cache.insert(
                        msg.query.clone(),
                        CachedLookup {
                            hits: hits.clone(),
                            items,
                            runs: None,
                        },
                    );
                    self.record_search = RecordSearch::Done {
                        query: msg.query,
                        hits,
                        items,
                        runs: RunLookup::Pending,
                    };
                }
                FetchedAnswer::Records(Err(e)) => self.record_search = RecordSearch::Failed(e),
                FetchedAnswer::Runs { hits, done } => {
                    if done {
                        if let Some(cached) = self.record_cache.get_mut(&msg.query) {
                            cached.runs = Some(hits.clone());
                        }
                    }
                    if let RecordSearch::Done { query, runs, .. } = &mut self.record_search {
                        if *query == msg.query {
                            *runs = RunLookup::Ready(hits);
                        }
                    }
                }
            }
        }
    }

    /// Draw the Discogs lane inside the already-open popup frame.
    ///
    /// `cursor` is the keyboard highlight within this lane (the popup has
    /// already subtracted the library rows above it). Returns what the user
    /// clicked, if anything — applied by the caller so the list doesn't
    /// mutate `self` mid-render.
    pub(crate) fn draw_record_results(
        &mut self,
        ui: &mut egui::Ui,
        cursor: Option<usize>,
        follow: bool,
    ) -> Option<Pick> {
        // Snapshot what we're drawing so the row loop can borrow `self` for
        // cover lookups without fighting the borrow on `record_search`.
        let state = self.record_search.clone();
        let query = self.search_query.trim().to_string();
        // Nothing asked yet: the popup is the library alone, no header.
        if matches!(state, RecordSearch::Idle) {
            return None;
        }
        ui.separator();
        crate::search_box::lane_header(ui, "On Discogs", LANE_DISCOGS);
        match state {
            // Returned above; the match still has to be total.
            RecordSearch::Idle => None,
            // The rows the answer lands in, as ghosts: the query is in the
            // field above and the lane is named, so no words are needed.
            RecordSearch::Loading(_) => {
                for i in 0..RECORD_HITS_SHOWN {
                    crate::ui::ghost_row(ui, ROW_H, ROW_COVER_PX, i);
                }
                None
            }
            RecordSearch::Failed(e) => {
                note(ui, &e);
                None
            }
            RecordSearch::Done {
                hits, items, runs, ..
            } => {
                let runs = shown_runs(&runs);
                if hits.is_empty() && runs.is_empty() {
                    note(ui, "No records on Discogs match that");
                    return None;
                }
                let mut chosen: Option<Pick> = None;
                let mut toggled: Option<(VinylList, RecordHit, bool, bool)> = None;
                let mut want_covers: Vec<String> = Vec::new();
                // Only the first few are drawn. The popup is a quick answer, so
                // it shows a glanceable handful and lets the footer account for
                // the rest, rather than becoming a list to scroll through.
                let shown = hits.len().min(self.records_cap());
                for (i, hit) in hits.iter().take(shown).enumerate() {
                    let selected = cursor == Some(i);
                    let tex = match self.dig_covers.get(&hit.thumb_url) {
                        Some(ThumbState::Ready(t)) => t.clone(),
                        Some(_) => None,
                        None => {
                            if !hit.thumb_url.is_empty() {
                                want_covers.push(hit.thumb_url.clone());
                            }
                            None
                        }
                    };
                    // Owning or wanting a record is the single most useful thing
                    // to know while digging, and it's free: both id sets are
                    // already in memory.
                    let owned = self.vinyl_owned.contains(&hit.release_id);
                    let wanted = self.vinyl_wanted.contains(&hit.release_id);
                    let top = ui.cursor().top();
                    let act = record_row(ui, hit, selected, tex, owned, wanted);
                    if selected && follow {
                        let x = ui.min_rect().x_range();
                        ui.scroll_to_rect(egui::Rect::from_x_y_ranges(x, top..=ui.cursor().top()), None);
                    }
                    match act {
                        Some(RowAct::Open) => chosen = Some(Pick::Record(hit.clone())),
                        // Wanting or collecting leaves the popup up: the whole
                        // point of a lookup list is to work down it, and
                        // dismissing after each add would mean re-running the
                        // search for every record.
                        Some(RowAct::Toggle(list)) => {
                            toggled = Some((list, hit.clone(), owned, wanted))
                        }
                        None => {}
                    }
                    // Hairlines between rows, not around them — the list reads
                    // as one block the way the rows on discogs.com do.
                    if i + 1 < shown {
                        let y = ui.min_rect().bottom();
                        ui.painter().hline(
                            ui.min_rect().x_range(),
                            y,
                            egui::Stroke::new(1.0, color::separator_opaque()),
                        );
                    }
                }
                if hits.is_empty() {
                    note(ui, "No records on Discogs match that");
                }
                // The artists, then the labels, those words name, each as a
                // strip of chips under the records. The chips continue the
                // cursor's index space, so the keyboard walks records, then
                // artists, then labels.
                let mut start = shown;
                for thread in [BrowseThread::Artist, BrowseThread::Label] {
                    let band: Vec<RunHit> =
                        runs.iter().filter(|r| r.thread == thread).cloned().collect();
                    if band.is_empty() {
                        continue;
                    }
                    let portraits: Vec<Option<Tex>> = band
                        .iter()
                        .map(|a| match self.dig_covers.get(&a.thumb_url) {
                            Some(ThumbState::Ready(t)) => t.clone(),
                            Some(_) => None,
                            None => {
                                if !a.thumb_url.is_empty() {
                                    want_covers.push(a.thumb_url.clone());
                                }
                                None
                            }
                        })
                        .collect();
                    let selected = cursor.and_then(|c| c.checked_sub(start));
                    if let Some(i) = run_band(ui, thread, &band, &portraits, selected) {
                        chosen = Some(Pick::Run(band[i].clone()));
                    }
                    start += band.len();
                }
                // Account for everything the rows didn't show, so the list
                // never implies it's the whole answer.
                if items as usize > shown {
                    if footer(ui, items).clicked() {
                        crate::util::open_url(&crate::util::discogs_url(None, &query));
                    }
                }
                // Cover requests and the membership edit are both issued after
                // the render borrow ends.
                for url in want_covers {
                    self.dig_cover(&url);
                }
                if let Some((list, hit, owned, wanted)) = toggled {
                    self.toggle_record_list(list, &hit, owned, wanted);
                }
                chosen
            }
        }
    }

    /// Add a looked-up record to a list, or take it back out.
    ///
    /// Mirrors the release sheet's own membership toggle so both surfaces
    /// behave identically — including the confirmation `request_vinyl_edit`
    /// interposes when an edit would destroy a collection copy (its date added,
    /// rating and notes can't be restored).
    ///
    /// Adding is by bare release id, which is all a lookup result has. Removing
    /// needs the *cached* row, since a collection copy is addressed by folder and
    /// instance id rather than release id; anything actually in a list has one,
    /// because that's where membership is read from.
    fn toggle_record_list(&mut self, list: VinylList, hit: &RecordHit, owned: bool, wanted: bool) {
        let label = edit_label(hit);
        let present = match list {
            VinylList::Collection => owned,
            VinylList::Wantlist => wanted,
        };
        let edit = if present {
            let Some(record) = self.vinyl_record_in(list, hit.release_id) else {
                self.status =
                    "That record isn't in the local cache yet — sync and try again.".into();
                return;
            };
            VinylEdit::Remove {
                list,
                record: Box::new(record),
            }
        } else {
            match list {
                VinylList::Collection => VinylEdit::Collect {
                    release_id: hit.release_id,
                    label,
                },
                VinylList::Wantlist => VinylEdit::Want {
                    release_ids: vec![hit.release_id],
                    label,
                },
            }
        };
        let ctx = self.egui_ctx.clone();
        self.request_vinyl_edit(ctx, edit);
    }

    /// Act on a chosen lookup result.
    ///
    /// A looked-up record is by definition one you may not own, so it goes
    /// through `open_release_sheet` — the bare-release path a dig uses — rather
    /// than the collection-keyed one. The sheet then does the rest of the work
    /// the design brief asks of a confirmed match: tracklist, videos, "other
    /// versions", marketplace price, and links to any copies already in the
    /// catalog.
    ///
    /// An artist or label opens its whole run as a page, because "show me
    /// what they made" is what typing such a name into a search asks for.
    pub(crate) fn open_pick(&mut self, pick: Pick, ctx: &egui::Context) {
        self.search_popup_open = false;
        self.search_cursor = None;
        match pick {
            Pick::Record(hit) => {
                let cover = if hit.cover_image_url.is_empty() {
                    Some(hit.thumb_url.clone()).filter(|u| !u.is_empty())
                } else {
                    Some(hit.cover_image_url.clone())
                };
                self.open_release_sheet(
                    hit.release_id,
                    hit.artist.clone(),
                    hit.title.clone(),
                    sheet_subtitle(&hit),
                    cover,
                    ctx,
                );
            }
            Pick::Run(run) => {
                // An open sheet may hold this run as its pane, where it
                // would stay unseen behind the tracks, so step off the
                // sheet the way a view switch does: a rolling video follows
                // as the record bar, an idle sheet goes.
                if let Some(s) = self.vinyl_sheet.as_mut() {
                    s.hidden = true;
                }
                self.open_run_page(run.thread, run.id, run.name)
            }
        }
    }

    /// How many record rows the lane draws: a glance, or all that was
    /// fetched once "Show more results" is asked.
    fn records_cap(&self) -> usize {
        if self.search_expanded {
            RECORD_PER_PAGE as usize
        } else {
            RECORD_HITS_SHOWN
        }
    }

    /// The answer holds more records than the short list shows.
    pub(crate) fn more_records(&self) -> bool {
        matches!(&self.record_search, RecordSearch::Done { hits, .. } if hits.len() > RECORD_HITS_SHOWN)
    }

    /// How many rows the Discogs list currently has, for keyboard navigation.
    ///
    /// Counts what's *drawn*, not what was fetched: arrowing past the last
    /// visible row would otherwise highlight nothing and Enter would open a
    /// record the user can't see. Artist, then label, chips count after the
    /// record rows.
    pub(crate) fn pick_count(&self) -> usize {
        match &self.record_search {
            RecordSearch::Done { hits, runs, .. } => {
                hits.len().min(self.records_cap()) + shown_runs(runs).len()
            }
            _ => 0,
        }
    }

    /// The record, artist or label at `i` in the current results, if any.
    pub(crate) fn pick_at(&self, i: usize) -> Option<Pick> {
        match &self.record_search {
            RecordSearch::Done { hits, runs, .. } => {
                let shown = hits.len().min(self.records_cap());
                if i < shown {
                    return hits.get(i).cloned().map(Pick::Record);
                }
                shown_runs(runs).into_iter().nth(i - shown).map(Pick::Run)
            }
            _ => None,
        }
    }
}

/// The chips the bands draw for this lookup, in cursor order: up to
/// [`RUN_HITS_SHOWN`] artists, then as many labels.
fn shown_runs(runs: &RunLookup) -> Vec<RunHit> {
    let RunLookup::Ready(all) = runs else {
        return Vec::new();
    };
    [BrowseThread::Artist, BrowseThread::Label]
        .into_iter()
        .flat_map(|t| all.iter().filter(move |r| r.thread == t).take(RUN_HITS_SHOWN))
        .cloned()
        .collect()
}

/// A strip of artist or label chips under the record rows. Returns the chip
/// clicked.
///
/// A chip, not a row: an artist or label has no format or year to stack, only
/// a name and a face, and four names side by side read as "the artists called
/// this" where four tall rows would look like four more records. Chips that
/// don't fit the width are simply not drawn — the strip is a quick offer, not
/// a list to scroll.
///
/// `selected` is the keyboard cursor within the band, if it's here.
fn run_band(
    ui: &mut egui::Ui,
    thread: BrowseThread,
    runs: &[RunHit],
    portraits: &[Option<Tex>],
    selected: Option<usize>,
) -> Option<usize> {
    let (band, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), BAND_H),
        egui::Sense::hover(),
    );
    ui.painter().hline(
        band.x_range(),
        band.top(),
        egui::Stroke::new(1.0, color::separator_opaque()),
    );
    let small = egui::TextStyle::Small.resolve(ui.style());
    let label = ui.painter().text(
        egui::pos2(band.left() + space::S3, band.center().y),
        egui::Align2::LEFT_CENTER,
        match thread {
            BrowseThread::Artist => "Artists",
            BrowseThread::Label => "Labels",
        },
        small.clone(),
        color::LABEL_3,
    );
    // Both captions take the wider one's column, so the artist and label
    // chips start on one line.
    let caption_w = ["Artists", "Labels"]
        .map(|t| ui.fonts(|f| f.layout_no_wrap(t.into(), small.clone(), color::LABEL_3).size().x))
        .into_iter()
        .fold(0.0, f32::max);
    let mut x = label.left() + caption_w + space::S3;
    let right = band.right() - space::S3;
    let mut clicked = None;
    for (i, a) in runs.iter().enumerate() {
        let name = crate::dig::strip_disambiguator(&a.name).to_string();
        let chip = crate::ui::chip::measure(ui, &name, CHIP_NAME_MAX_W);
        if x + chip.width > right {
            break;
        }
        let resp = crate::ui::chip::show(
            ui,
            &chip,
            egui::pos2(x, band.center().y - crate::ui::chip::H / 2.0),
            ui.id().with(("run-chip", a.thread == BrowseThread::Label, a.id)),
            portraits.get(i).and_then(|p| p.as_ref()),
            crate::browse_page::thread_icon(thread),
            selected == Some(i),
        );
        let note = match thread {
            BrowseThread::Artist => format!("Every release by {}", a.name),
            BrowseThread::Label => format!("Every release on {}", a.name),
        };
        if resp
            .on_hover_note(note)
            .clicked()
        {
            clicked = Some(i);
        }
        x += chip.width + space::S2;
    }
    clicked
}

/// The strip under the rows: how many matches there are in total, and a
/// way out to the full result set on discogs.com.
///
/// The count is the honest part — a lookup that found 1,204 matches and drew
/// three of them should say so, or the list quietly misrepresents itself as the
/// whole answer. The click-through goes to the browser rather than paginating
/// in-app: past the first handful the user is browsing, and the browser is
/// better at that than a popup under a search field.
fn footer(ui: &mut egui::Ui, items: u32) -> egui::Response {
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), egui::Sense::click());
    let hot =
        ui.ctx()
            .animate_bool_with_time(resp.id.with("hot"), resp.hovered(), ROW_HIGHLIGHT_ANIM);
    if hot > 0.0 {
        ui.painter().rect_filled(
            rect,
            ui.visuals().widgets.hovered.rounding,
            ui.visuals()
                .widgets
                .hovered
                .weak_bg_fill
                .gamma_multiply(hot),
        );
    }
    ui.painter().hline(
        rect.x_range(),
        rect.top(),
        egui::Stroke::new(1.0, color::separator_opaque()),
    );
    let style = egui::TextStyle::Small.resolve(ui.style());
    ui.painter().text(
        egui::pos2(rect.left() + space::S3, rect.center().y),
        egui::Align2::LEFT_CENTER,
        format!("{} matches on Discogs", thousands(items)),
        style.clone(),
        color::LABEL_3,
    );
    // The affordance brightens with the row, so it reads as the thing the click
    // does rather than as decoration.
    ui.painter().text(
        egui::pos2(rect.right() - space::S3, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        "View all  →",
        style,
        if hot > 0.0 {
            color::LABEL
        } else {
            color::LABEL_3
        },
    );
    resp
}

/// Group a count with thin separators: `1204` reads as `1,204`. Big numbers are
/// the normal case here (a common word matches thousands of releases), and an
/// ungrouped five-digit run is genuinely hard to size up at a glance.
pub(crate) fn thousands(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// One line of muted text in the popup, for every state that has no rows.
fn note(ui: &mut egui::Ui, text: &str) {
    ui.add_space(space::S2);
    ui.horizontal(|ui| {
        ui.add_space(space::S3);
        ui.label(egui::RichText::new(text).color(color::LABEL_3));
    });
    ui.add_space(space::S2);
}

/// What a click on a result row asked for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowAct {
    /// The row itself — open this record's sheet.
    Open,
    /// One of the two membership buttons. Adds when the record isn't in that
    /// list, removes when it is.
    Toggle(VinylList),
}

/// Paint one Discogs result. Returns what the user clicked, if anything.
///
/// Four stacked lines against a large cover, in the order a digger reads them:
/// the **format** as a small eyebrow, the **title** in bold, the **artist**, and
/// finally `year · country`. Identity first, provenance last — the eyebrow says
/// what kind of object this is before you've read a word of it, which is the
/// question that decides whether a row is worth your attention at all.
///
/// The label and catalog number are deliberately *not* here. They're what
/// separates two pressings of the same record, which matters once you've picked
/// a record and are choosing between its versions — the release sheet's job.
/// In a three-row lookup they'd crowd out the identity the list exists to show.
fn record_row(
    ui: &mut egui::Ui,
    hit: &RecordHit,
    selected: bool,
    tex: Option<Tex>,
    owned: bool,
    wanted: bool,
) -> Option<RowAct> {
    let (slot, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), ROW_H),
        egui::Sense::click(),
    );
    let hot = ui.ctx().animate_bool_with_time(
        resp.id.with("hot"),
        selected || resp.hovered(),
        ROW_HIGHLIGHT_ANIM,
    );
    if hot > 0.0 {
        let inset = 2.0 * (1.0 - hot);
        ui.painter().rect_filled(
            slot.shrink2(egui::vec2(inset, inset * 0.5)),
            ui.visuals().widgets.hovered.rounding,
            ui.visuals()
                .widgets
                .hovered
                .weak_bg_fill
                .gamma_multiply(hot),
        );
    }
    let pad = space::S3;
    let art = egui::Rect::from_min_size(
        egui::pos2(slot.left() + pad, slot.center().y - ROW_COVER_PX / 2.0),
        egui::vec2(ROW_COVER_PX, ROW_COVER_PX),
    );
    let rounding = egui::Rounding::same(radius::XS);
    // Covers arrive whenever the CDN answers; cross-fade so a late texture
    // doesn't punch a hole in a settled list.
    let art_t =
        ui.ctx()
            .animate_bool_with_time(resp.id.with("art"), tex.is_some(), COVER_FADE_ANIM);
    if art_t < 1.0 {
        ui.painter().rect_filled(art, rounding, color::surface_hi());
    }
    if let Some(handle) = &tex {
        egui::Image::new(handle)
            .rounding(rounding)
            .tint(egui::Color32::WHITE.gamma_multiply(art_t))
            .paint_at(ui, art);
    }

    // The two membership buttons, laid out from the right edge inward. Done
    // before the text so the lines know where to stop rather than running
    // underneath them.
    // Right-to-left, so the wantlist goes first to land on the right: the
    // pair reads collection, wantlist, the order the shelf tabs, the record
    // sheet's buttons and the header counts all use.
    let mut act = None;
    let mut right_edge = slot.right() - pad;
    for (list, present) in [
        (VinylList::Wantlist, wanted),
        (VinylList::Collection, owned),
    ] {
        let c = egui::pos2(right_edge - LIST_BTN_R, slot.center().y);
        let hit_rect =
            egui::Rect::from_center_size(c, egui::vec2(LIST_BTN_R * 2.2, LIST_BTN_R * 2.2));
        let br = ui.interact(
            hit_rect,
            resp.id.with(("list", list == VinylList::Collection)),
            egui::Sense::click(),
        );
        if br.clicked() {
            act = Some(RowAct::Toggle(list));
        }
        draw_list_button(ui, c, list, present, br.hovered(), hot);
        // A tooltip, because a symbol alone can't say that clicking a filled one
        // takes the record back out again.
        br.on_hover_note(match (list, present) {
            (VinylList::Collection, false) => "Add to your collection",
            (VinylList::Collection, true) => "Remove from your collection",
            (VinylList::Wantlist, false) => "Add to your wantlist",
            (VinylList::Wantlist, true) => "Remove from your wantlist",
        });
        right_edge -= LIST_BTN_R * 2.0 + space::S3;
    }
    // Clicking a button must not also open the sheet behind it.
    if act.is_none() && resp.clicked() {
        act = Some(RowAct::Open);
    }

    let text_x = art.right() + space::S4;
    let avail = (right_edge - space::S2 - text_x).max(0.0);
    let painter = ui.painter();

    // Four baselines measured off the row centre, so the block stays vertically
    // centred against the cover however tall the row is.
    let eyebrow_y = slot.center().y - 27.0;
    let title_y = slot.center().y - 9.0;
    let artist_y = slot.center().y + 10.0;
    let meta_y = slot.center().y + 27.0;

    // The format eyebrow: a small category word above the title, the way
    // a sleeve names its carrier rather than as another line of prose.
    let eyebrow = format_eyebrow(&hit.format);
    if !eyebrow.is_empty() {
        clipped_line(
            ui,
            painter,
            egui::pos2(text_x, eyebrow_y),
            avail,
            eyebrow,
            egui::TextStyle::Small,
            color::LABEL_3,
        );
    }

    let title = if hit.title.is_empty() {
        format!("Release {}", hit.release_id)
    } else {
        hit.title.clone()
    };
    clipped_line(
        ui,
        painter,
        egui::pos2(text_x, title_y),
        avail,
        title,
        egui::TextStyle::Body,
        color::LABEL,
    );
    if !hit.artist.is_empty() {
        clipped_line(
            ui,
            painter,
            egui::pos2(text_x, artist_y),
            avail,
            hit.artist.clone(),
            egui::TextStyle::Small,
            color::LABEL_2,
        );
    }
    let meta = pressing_line(hit);
    if !meta.is_empty() {
        clipped_line(
            ui,
            painter,
            egui::pos2(text_x, meta_y),
            avail,
            meta,
            egui::TextStyle::Small,
            color::LABEL_3,
        );
    }
    act
}

/// How a record names itself in the status line and the confirmation dialog for
/// a membership edit.
///
/// Discogs regularly returns a release with no parsed artist (an untitled white
/// label, or a title with no ` - ` separator). Formatting unconditionally would
/// leave a dangling "— Title" in the status bar, so a missing artist collapses
/// to the title alone.
fn edit_label(hit: &RecordHit) -> String {
    if hit.artist.is_empty() {
        hit.title.clone()
    } else {
        format!("{} — {}", hit.artist, hit.title)
    }
}

/// Paint one membership button: the shelf's own mark (`ui::icon::shelf`),
/// drawn at the size it has on the record sheet's buttons and the shelf tabs,
/// so the pair here reads as the same two icons and not a larger cousin.
///
/// **Filled means you have it.** The same symbol carries both the state and the
/// action, so a row needs no separate badge — an outline is an invitation, a
/// solid one is a fact.
///
/// The buttons stay dim until the row is hovered, then rise to full strength —
/// three rows each showing two lit controls would fight the titles for
/// attention, and you only need them on the row you're pointing at.
fn draw_list_button(
    ui: &egui::Ui,
    c: egui::Pos2,
    list: VinylList,
    present: bool,
    hovered: bool,
    row_hot: f32,
) {
    let p = ui.painter();
    // A present mark stays legible on an unhovered row — it's reporting a fact
    // the user should see without pointing at anything. An absent one is only
    // an offer, so it fades up with the row.
    let base = if present {
        color::LABEL_2
    } else {
        color::LABEL_3.gamma_multiply(0.35 + 0.65 * row_hot)
    };
    let ink = if hovered { color::LABEL } else { base };
    if hovered {
        p.circle_filled(c, LIST_BTN_R + 3.0, color::surface_hi());
    }
    crate::ui::icon::shelf(p, c, crate::ui::icon::SHELF_R, ink, present, list);
}

/// The small category label above the title: the *carrier*, not the full format
/// string.
///
/// Discogs hands back `Vinyl, 12", 33 ⅓ RPM, Album` — accurate but far too long
/// to sit above a title. What a digger reads at this position is only "is this a
/// record?", so this reduces to the carrier.
/// The sizes and speeds still appear on the meta line via [`pressing_line`].
fn format_eyebrow(format: &str) -> String {
    let f = format.to_ascii_lowercase();
    // Order matters: the non-vinyl carriers are checked first so a "CD, Comp"
    // can't match on the `lp` inside a word like "sampler".
    let carrier = if f.contains("cassette") {
        "Cassette"
    } else if f.contains("dvd") {
        "DVD"
    } else if f.contains("shellac") {
        "Shellac"
    } else if f.contains("cd") {
        "CD"
    } else if f.contains("file") {
        "Digital"
    } else if f.contains("vinyl")
        || f.contains("lp")
        || f.contains("12\"")
        || f.contains("10\"")
        || f.contains("7\"")
    {
        "Vinyl"
    } else {
        return String::new();
    };
    carrier.to_string()
}

/// The row's last line: `year · country`, the two facts that place a pressing
/// in time and space.
///
/// Label and catalog number are left out on purpose — see [`record_row`]. They
/// still reach the user through the release sheet, whose subtitle is built by
/// [`sheet_subtitle`] and has room for the full citation.
fn pressing_line(hit: &RecordHit) -> String {
    [hit.year.trim(), hit.country.trim()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// The fuller citation handed to the release sheet when a lookup result is
/// opened: everything that identifies this exact pressing, including the format
/// details and the label/catalog number the row omits.
///
/// Label and catalog number are joined with a space rather than a separator —
/// "Environ ENV 006", the way a record is actually cited, not "Environ · ENV 006".
fn sheet_subtitle(hit: &RecordHit) -> String {
    dots(&[
        non_empty(&hit.year).as_deref(),
        non_empty(&hit.format).as_deref(),
        imprint(non_empty(&hit.label).as_deref(), non_empty(&hit.catno).as_deref()).as_deref(),
        non_empty(&hit.country).as_deref(),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit() -> RecordHit {
        RecordHit {
            release_id: 1,
            artist: "Drexciya".into(),
            title: "Deep Sea Dweller".into(),
            year: "1992".into(),
            label: "Shockwave Records".into(),
            catno: "SW1007".into(),
            country: "US".into(),
            format: "Vinyl, 12\", 33 ⅓ RPM".into(),
            thumb_url: String::new(),
            cover_image_url: String::new(),
        }
    }

    #[test]
    fn meta_line_is_year_and_country() {
        assert_eq!(pressing_line(&hit()), "1992 · US");
    }

    /// Discogs leaves plenty of these blank; a missing field should vanish
    /// rather than leave a dangling separator.
    #[test]
    fn meta_line_drops_empty_fields() {
        let mut h = hit();
        h.country = String::new();
        assert_eq!(pressing_line(&h), "1992");
        h.year = String::new();
        assert_eq!(pressing_line(&h), "");
    }

    /// The sheet gets the full citation the compact row leaves out.
    #[test]
    fn sheet_subtitle_carries_the_full_citation() {
        assert_eq!(
            sheet_subtitle(&hit()),
            "1992 · Vinyl, 12\", 33 ⅓ RPM · Shockwave Records SW1007 · US"
        );
    }

    #[test]
    fn sheet_subtitle_joins_label_and_catno_without_a_separator() {
        let mut h = hit();
        h.format = String::new();
        h.country = String::new();
        assert_eq!(sheet_subtitle(&h), "1992 · Shockwave Records SW1007");
    }

    /// The eyebrow reduces a long format string to just the carrier.
    #[test]
    fn eyebrow_reduces_format_to_the_carrier() {
        assert_eq!(
            format_eyebrow("Vinyl, 12\", 33 ⅓ RPM, Album"),
            "Vinyl"
        );
        assert_eq!(format_eyebrow("LP, Album, Reissue"), "Vinyl");
        assert_eq!(format_eyebrow("CD, Compilation"), "CD");
        assert_eq!(format_eyebrow("Cassette, Album"), "Cassette");
        assert_eq!(format_eyebrow("File, FLAC, Album"), "Digital");
    }

    /// A CD compilation must not match on the `lp` hiding inside "Sampler".
    #[test]
    fn eyebrow_does_not_read_a_cd_as_vinyl() {
        assert_eq!(format_eyebrow("CD, Sampler"), "CD");
    }

    /// Discogs sometimes gives no format at all; the eyebrow then says nothing
    /// rather than guessing a carrier.
    #[test]
    fn eyebrow_is_empty_when_the_format_is_unknown() {
        assert_eq!(format_eyebrow(""), "");
        assert_eq!(format_eyebrow("Box Set"), "");
    }

    #[test]
    fn edit_label_names_artist_and_title() {
        assert_eq!(edit_label(&hit()), "Drexciya — Deep Sea Dweller");
    }

    /// A white label with no parsed artist must not produce a dangling dash.
    #[test]
    fn edit_label_drops_the_dash_without_an_artist() {
        let mut h = hit();
        h.artist = String::new();
        assert_eq!(edit_label(&h), "Deep Sea Dweller");
    }
}
