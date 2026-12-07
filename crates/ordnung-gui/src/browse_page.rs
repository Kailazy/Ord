//! The browse page: one label's or one artist's discography, read front to back.
//!
//! The dig's artist and label threads sample — one random find per pull. This
//! is the deliberate version: click a label anywhere (the record sheet's
//! header, a shelf or seller card's menu), or an artist in the search box's
//! Discogs results, and read the whole catalog as a list, with your own
//! shelves marked on every row. For the labels that define a sound — Chain
//! Reaction, Basic Channel, Underground Resistance — and for the artists whose
//! every 12" is worth knowing, reading the run in order *is* the dig.
//!
//! Rides `GET /labels/{id}/releases` and `GET /artists/{id}/releases` (the
//! same browses the dig's threads use). A run is read whole, page by page
//! as Discogs serves it (500 rows a page for an artist, 100 for a label),
//! the first shown as it lands and the rest behind it, and
//! sorted here by date, because Discogs hands neither back in a useful
//! order: a label's opens on whatever compilations merely credit it, and an
//! artist's comes by *role* (their own records, then the remixes, then the
//! appearances), each group starting over at their first year. An artist's
//! can be read by alias instead, their own name's records first and then
//! each other name they record under (`Config::artist_run_by_alias`). A
//! record credited to one of those other names (an alias, a group, a name
//! variation, read from `GET /artists/{id}`) wears that name as a pill in
//! place of the credit. Rows are narrowed by the same "Release formats"
//! setting the Discogs release picker honours
//! (`Config::shows_release_format`): hide CDs and files there and they drop
//! out of the run here too. Master rows with no format of their own are kept
//! rather than mislabeled. A run with nothing on the shown formats at all (a
//! digital-only label for a records-only digger) shows every format instead
//! of an empty page. One paced request per page not yet in the catalog's
//! page cache (`spawn_run_cache` fills it while idle), at most [`RUN_MAX_PAGES`]
//! of them: a major label runs to thousands, so a run cut there says what
//! it holds under its pager.

use super::*;
use ordnung_core::discogs::{BrowsePage, BrowseRelease, BrowseThread};

/// Window width — versions-panel wide: rows carry year, format and catalog
/// number beside the credit, and wrapping those makes the run unreadable.
const PANEL_W: f32 = 560.0;
/// Window height, held from the click frame so nothing grows as the run lands.
const PANEL_H: f32 = 560.0;
/// How far each further run window opens from the one before.
const CASCADE: f32 = 28.0;

/// Side of a row's sleeve thumbnail.
const THUMB: f32 = 48.0;

/// Rows of a sorted run shown at a time, so a page costs the frame the same
/// however long the run.
const RUN_PAGE: usize = 100;
/// How many pages of a run are read. Discogs serves an artist 500 rows a
/// page but a label 100, and a major label runs to thousands of pages, so
/// the read stops here and the pager says what it got.
const RUN_MAX_PAGES: u32 = 10;

/// How long the app sits untouched before [`spawn_run_cache`] takes a request.
const RUN_CACHE_IDLE: Duration = Duration::from_secs(3);

/// The open browse page: whose run (a label's or an artist's), which page of
/// it, and the rows.
pub(crate) struct BrowsePanel {
    /// Names this run and the replies of its read.
    pub key: u64,
    /// Names its window: the key, unless an alias switch handed it another's.
    win: u64,
    /// How far off centre that window opens.
    offset: f32,
    /// What the find field holds.
    find: String,
    /// Which association the page follows — the imprint's catalog or the
    /// artist's discography. Decides the endpoint, the title glyph and what a
    /// row's caption has room for.
    pub thread: BrowseThread,
    /// Discogs label or artist id — what the browse actually pages. 0 while
    /// the id is still being resolved from the release the page was opened
    /// from (label pages only; an artist page is opened by id).
    pub id: u64,
    /// Name for the title bar, best known so far (a release's own label string
    /// until the detail resolves the canonical one).
    pub name: String,
    /// 1-based page currently shown.
    pub page: u32,
    /// Total releases across the run, as Discogs counts them (all formats).
    pub items: u32,
    /// The rows, vinyl-filtered and pressing-deduplicated: the whole sorted
    /// run's.
    pub releases: Vec<BrowseRelease>,
    pub loading: bool,
    /// Why there's nothing to show, when there isn't.
    pub error: Option<String>,
    /// Every page of this run read so far, raw, keyed by Discogs's page
    /// number: the run is read into here whole (see [`read_run`]), and the
    /// rows are rebuilt from it on every arrival, order change and page turn.
    pub cache: HashMap<u32, BrowsePage>,
    /// An artist's kin (aliases, groups, name variations), once read: which
    /// rows wear a pill, and the by-alias grouping. A label has none.
    pub kin: Option<discogs::ArtistDetail>,
    /// Pages Discogs serves of the run, 0 until the first arrives; the run
    /// is being read until `cache` holds them all.
    pub run_pages: u32,
    /// The names the alias bar offers, each a run of its own: the artist
    /// first, then their aliases, then the groups they are in (true). Set
    /// from the first run's kin and carried along as the bar switches runs,
    /// so it holds still under the cursor. Empty until the kin lands.
    pub family: Vec<(discogs::NamedRef, bool)>,
    /// A label's profile, parent and sublabels, once read. An artist has none.
    pub about: Option<discogs::LabelDetail>,
    /// The record sheet has shown this run as its pane: it is drawn there,
    /// not as a window, while that sheet is up (see `draw_browse_page`).
    pub in_sheet: bool,
}

impl BrowsePanel {
    fn new(thread: BrowseThread, id: u64, name: String) -> Self {
        Self {
            key: 0,
            win: 0,
            offset: 0.0,
            find: String::new(),
            thread,
            id,
            name,
            page: 1,
            items: 0,
            releases: Vec::new(),
            loading: false,
            error: None,
            cache: HashMap::new(),
            kin: None,
            run_pages: 0,
            family: Vec::new(),
            about: None,
            in_sheet: false,
        }
    }

    /// Pages of the run are still on their way.
    fn reading(&self) -> bool {
        self.cache.len() < self.run_pages.min(RUN_MAX_PAGES) as usize
    }

    /// The artist's name as Discogs spells it, and the other names the same
    /// act records under (aliases, groups, name variations), once the kin
    /// has arrived.
    fn names(&self) -> (String, Vec<String>) {
        match &self.kin {
            Some(k) => (
                k.name.clone(),
                k.aliases
                    .iter()
                    .chain(&k.groups)
                    .map(|r| r.name.clone())
                    .chain(k.namevariations.iter().cloned())
                    .collect(),
            ),
            None => (self.name.clone(), Vec::new()),
        }
    }
}

/// One finished browse-page fetch, handed back to the UI thread.
pub(crate) struct BrowseFetched {
    /// The panel the read was started for.
    pub key: u64,
    /// Whose run the fetch was for — a result for a panel since re-pointed at
    /// another label or artist is dropped.
    pub thread: BrowseThread,
    pub id: u64,
    /// Canonical name, when the fetch resolved it (a label page opened from
    /// a record does; artist pages don't need to).
    pub name: Option<String>,
    /// Discogs's page number of the run; 0 for a reply that carries the kin
    /// or the label's detail instead of a page.
    pub page: u32,
    pub result: std::result::Result<BrowsePage, String>,
    /// An artist run's kin, when this reply carries it instead of a page.
    pub kin: Option<discogs::ArtistDetail>,
    /// A label's detail, when this reply carries it instead of a page.
    pub about: Option<discogs::LabelDetail>,
}

/// What a row asked for, applied after the window releases its borrows.
/// The open run, snapshotted for one pass of drawing (see
/// [`App::browse_snapshot`]).
pub(crate) struct BrowseSnap {
    pub key: u64,
    find: String,
    pub thread: BrowseThread,
    pub name: String,
    page: u32,
    pages: u32,
    loading: bool,
    error: Option<String>,
    rows: Vec<BrowseRow>,
    /// More of the run is still being read.
    reading: bool,
    /// Releases read and the run's total, when Discogs holds more than
    /// [`RUN_MAX_PAGES`] pages of it.
    cut: Option<(usize, u32)>,
    by_alias: bool,
    /// The alias bar's names (group or not), and which one is open.
    family: Vec<(String, bool)>,
    at: Option<usize>,
    about: Option<discogs::LabelDetail>,
}

/// What one pass of the rows asked for (see [`App::browse_apply`]).
#[derive(Default)]
pub(crate) struct BrowseOut {
    act: Option<Act>,
    want_covers: Vec<String>,
    hover_row: Option<usize>,
}

struct BrowseRow {
    /// Index in the panel's releases, which a row's act names.
    index: usize,
    cover: Option<Tex>,
    /// Where the sleeve comes from, for rows that scroll into view
    /// before theirs has been asked for.
    thumb: Option<String>,
    artist: String,
    title: String,
    /// `1994 · 12" · CR-03`, whichever parts exist. An artist's rows
    /// name the label too, since it varies down their run.
    sub: String,
    /// Credited as remixer rather than as the artist (artist runs only).
    remix: bool,
    /// Another of the artist's names this record is credited to, worn as a
    /// pill in place of the credit (artist runs only).
    alias: Option<String>,
    owned: bool,
    wanted: bool,
    /// A wantlist edit on this record is in flight or queued.
    pending: bool,
    /// The record the open sheet shows: the row you came from.
    shown: bool,
}

enum Act {
    /// Open this release's sheet — listen before judging the sleeve.
    Open(usize),
    /// Add it to the Discogs wantlist.
    Want(usize),
    /// Start a dig from it.
    Dig(usize),
    /// Turn to another page of the run.
    Page(u32),
    /// Order an artist's run by alias (true) or by date.
    Sort(bool),
    /// Open the run of the alias bar's name at this index.
    Name(usize),
    /// Open another label's run: the parent or a sublabel.
    Label(discogs::NamedRef),
    /// Narrow the run to the rows matching this.
    Find(String),
}

/// Keep the rows a record digger wants: pressings (or format-unknown master
/// rows, which are usually records too), one per *work* — a label page lists
/// the original, the repress and every regional edition separately.
/// The page's records, one row per work. Discogs lists every pressing of a
/// record in the run (test pressing, standard, repress) and puts them in no
/// useful order; the row that survives the collapse is the pressing on one of
/// your shelves when there is one, else the first listed. That keeps the row's
/// id pointing at *your* copy, so the shelf marks and the sheet it opens
/// agree with your collection instead of with whichever pressing came first.
///
/// Which formats make the page is the user's "Release formats" setting, the
/// one the Discogs release picker filters by — one config, so a collector who
/// hides CDs there never scrolls past them here either. A row with no format
/// of its own (a master entry) is unknown, not hidden, and stays.
///
/// A run with nothing on the shown formats (a digital-only label, an artist
/// who only ever released files) is still a run: rather than an empty page,
/// every format is shown, each row's caption naming its format so nothing
/// reads as a pressing that isn't one.
fn crate_rows(
    page: &BrowsePage,
    owned: &HashSet<u64>,
    wanted: &HashSet<u64>,
    formats: &crate::config::Config,
) -> Vec<BrowseRelease> {
    let rows = collapse_rows(
        page.releases
            .iter()
            .filter(|r| !r.format_known || formats.shows_release_format(&r.format)),
        owned,
        wanted,
    );
    if rows.is_empty() && !page.releases.is_empty() {
        return collapse_rows(page.releases.iter(), owned, wanted);
    }
    rows
}

/// One row per work out of `releases`, the surviving pressing chosen by
/// shelf rank (owned, then wanted, then first listed).
fn collapse_rows<'a>(
    releases: impl Iterator<Item = &'a BrowseRelease>,
    owned: &HashSet<u64>,
    wanted: &HashSet<u64>,
) -> Vec<BrowseRelease> {
    let mut slot: HashMap<String, usize> = HashMap::new();
    let mut rows: Vec<BrowseRelease> = Vec::new();
    for r in releases {
        let (a, t) = crate::dig::row_artist_title(r);
        let key = crate::dig::work_key(&a, &t);
        let rank = |id: u64| -> u8 {
            if owned.contains(&id) {
                2
            } else if wanted.contains(&id) {
                1
            } else {
                0
            }
        };
        match slot.get(&key) {
            None => {
                slot.insert(key, rows.len());
                rows.push(r.clone());
            }
            Some(&i) if rank(r.release_id) > rank(rows[i].release_id) => {
                rows[i] = r.clone();
            }
            Some(_) => {}
        }
    }
    rows
}

/// Whose name a row of an artist's run is credited to.
enum Credit<'a> {
    /// The artist's own.
    Own,
    /// Another name of theirs (an alias, a group, a name variation): worn as
    /// a pill, and the run's second group when sorted by alias.
    Alias(&'a str),
    /// Someone else's: a record they remixed or appear on.
    Other,
}

/// Which of `own` and the `kin` names the row's `credit` is, read the way
/// Discogs writes them: a `*` marks a name variation, `(2)` tells two
/// artists of one name apart, and neither is part of the name.
fn credit_of<'a>(credit: &str, own: &str, kin: &'a [String]) -> Credit<'a> {
    let fold = |s: &str| crate::dig::strip_disambiguator(s.trim().trim_end_matches('*')).to_lowercase();
    let c = fold(credit);
    if c == fold(own) {
        return Credit::Own;
    }
    match kin.iter().find(|k| fold(k) == c) {
        Some(k) => Credit::Alias(crate::dig::strip_disambiguator(k)),
        None => Credit::Other,
    }
}

/// Order an artist's run. Discogs lists it by role, each group starting over
/// at the artist's first year; here it is one timeline (undated rows last,
/// Discogs's order breaking ties) or, `by_alias`, the artist's own records
/// first, then each other name they record under, A to Z, then the records
/// of others they remixed or appear on, every group by date.
fn sort_run(rows: &mut [BrowseRelease], by_alias: bool, own: &str, kin: &[String]) {
    rows.sort_by_key(|r| r.year.filter(|y| *y > 0).unwrap_or(u16::MAX));
    if by_alias {
        rows.sort_by_cached_key(|r| match credit_of(&crate::dig::row_artist_title(r).0, own, kin) {
            Credit::Own => (0, String::new()),
            Credit::Alias(a) => (1, a.to_lowercase()),
            Credit::Other => (2, String::new()),
        });
    }
}

/// Whether a row has every word of `find` somewhere in what it says.
fn found(r: &BrowseRelease, find: &str) -> bool {
    let year = r.year.unwrap_or(0).to_string();
    let hay = [&r.artist, &r.title, &r.label, &r.catno, &r.format, &year]
        .map(|s| s.to_lowercase())
        .join(" ");
    find.to_lowercase().split_whitespace().all(|w| hay.contains(w))
}

/// The mark a run carries wherever it is named: a head for an artist's, a
/// house for a label's.
pub(crate) fn thread_icon(thread: BrowseThread) -> &'static str {
    use crate::ui::phosphor_icons::{app, named};
    match thread {
        BrowseThread::Label => named(app::HOUSE),
        BrowseThread::Artist => named(app::USER),
    }
}

/// Read a label's detail, background-paced so a click goes first, and hand
/// it to the open run.
fn send_label_about(
    key: u64,
    cat: &Catalog,
    client: &discogs::Client,
    id: u64,
    tx: &std::sync::mpsc::Sender<BrowseFetched>,
    ctx: &egui::Context,
) {
    let client = client.clone().background();
    let Ok(about) = cat.label_cached_or(id, || client.fetch_label(id)) else {
        return;
    };
    let _ = tx.send(BrowseFetched {
        key,
        thread: BrowseThread::Label,
        id,
        name: None,
        page: 0,
        result: Ok(BrowsePage::default()),
        kin: None,
        about: Some(about),
    });
    ctx.request_repaint();
}

/// Read a run whole, up to [`RUN_MAX_PAGES`]: the first page now, then what
/// the rows need to read right (an artist's kin for the alias pills and
/// grouping, a label's profile) and the remaining pages behind it, each
/// handed back as it lands so the rows fill in. One thread, so the pages
/// take the pace in order and a click elsewhere goes first. `name` rides
/// the first reply when the caller resolved it (a label page opened from a
/// record). Every part comes through the catalog's page cache
/// ([`run_page`]), so a run read before, here or by [`spawn_run_cache`],
/// costs no request.
fn read_run(
    key: u64,
    db: &Path,
    client: discogs::Client,
    thread: BrowseThread,
    id: u64,
    name: Option<String>,
    tx: &std::sync::mpsc::Sender<BrowseFetched>,
    ctx: &egui::Context,
) {
    let reply = |page: u32,
                 result: std::result::Result<BrowsePage, String>,
                 name: Option<String>,
                 kin: Option<discogs::ArtistDetail>| {
        let _ = tx.send(BrowseFetched { key, thread, id, name, page, result, kin, about: None });
        ctx.request_repaint();
    };
    let cat = match Catalog::open(db) {
        Ok(cat) => cat,
        Err(e) => return reply(1, Err(e.to_string()), name, None),
    };
    let first = run_page(&cat, &client, thread, id, 1);
    let pages = first.as_ref().map_or(0, |p| p.pages);
    reply(1, first.map_err(|e| e.to_string()), name, None);
    if pages == 0 {
        return;
    }
    match thread {
        BrowseThread::Artist => {
            if let Ok(kin) = cat.artist_cached_or(id, || client.fetch_artist(id)) {
                reply(0, Ok(BrowsePage::default()), None, Some(kin));
            }
        }
        BrowseThread::Label => send_label_about(key, &cat, &client, id, tx, ctx),
    }
    let client = client.background();
    for page in 2..=pages.min(RUN_MAX_PAGES) {
        reply(page, run_page(&cat, &client, thread, id, page).map_err(|e| e.to_string()), None, None);
    }
}

/// One 500-row page of a run, from the catalog's cache or Discogs.
fn run_page(
    cat: &Catalog,
    client: &discogs::Client,
    thread: BrowseThread,
    id: u64,
    page: u32,
) -> ordnung_core::Result<BrowsePage> {
    cat.run_page_cached_or(thread, id, page, || client.browse_run(thread, id, page))
}

/// Read the artist and label runs behind the collection and the wantlist
/// into the page cache while nobody is using the app
/// ([`config::Config::auto_cache_runs`]), so their pages open without a
/// request. Background-paced and only after [`RUN_CACHE_IDLE`] without
/// input, checked before every request, so a click never queues behind it.
pub(crate) fn spawn_run_cache(db: PathBuf) {
    let wait = || {
        while util::idle_for() < RUN_CACHE_IDLE {
            thread::sleep(Duration::from_millis(500));
        }
    };
    thread::spawn(move || loop {
        wait();
        let todo = Catalog::open(&db).and_then(|cat| cat.runs_to_cache()).unwrap_or_default();
        for (thread, id) in todo {
            wait();
            // Read per run, so the switch and a new token take hold at once.
            let cfg = config::Config::load();
            let token = cfg.discogs_token.trim();
            if !cfg.auto_cache_runs || token.is_empty() {
                break;
            }
            let client = discogs::Client::new(token).background();
            let Ok(cat) = Catalog::open(&db) else { break };
            let Ok(first) = run_page(&cat, &client, thread, id, 1) else {
                // Offline, or a run Discogs no longer serves: no hurry.
                thread::sleep(Duration::from_secs(60));
                continue;
            };
            wait();
            match thread {
                BrowseThread::Artist => drop(cat.artist_cached_or(id, || client.fetch_artist(id))),
                BrowseThread::Label => drop(cat.label_cached_or(id, || client.fetch_label(id))),
            }
            for page in 2..=first.pages.min(RUN_MAX_PAGES) {
                wait();
                let _ = run_page(&cat, &client, thread, id, page);
            }
        }
        // The shelves change a few records at a time; look again later.
        thread::sleep(Duration::from_secs(600));
    });
}

/// What the label page says about the label, read like a header under the
/// title: one quiet line of family (the parent, the sublabels: one named,
/// more behind a count that opens a list), then the profile clamped to
/// two lines, a click reading it all. Each named label opens its run.
fn label_about_ui(ui: &mut egui::Ui, about: &discogs::LabelDetail, out: &mut BrowseOut) {
    use crate::ui::tokens::{color, font, space};
    if about.profile.is_empty() && about.parent.is_none() && about.sublabels.is_empty() {
        return;
    }
    let name = |r: &discogs::NamedRef| crate::dig::strip_disambiguator(&r.name).to_string();
    // Two quiet lines set tight: no row is held to a button's height.
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = space::S1;
        ui.spacing_mut().interact_size.y = 0.0;
        let family = about.parent.is_some() || !about.sublabels.is_empty();
        if family {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let text = |ui: &mut egui::Ui, t: &str, ink| {
                    ui.label(egui::RichText::new(t).font(font::footnote()).color(ink));
                };
                // A name cut to the room left on the line, so a long one never
                // widens the window.
                let link = |ui: &mut egui::Ui, r: &discogs::NamedRef, out: &mut BrowseOut| {
                    let g = crate::ui::text::truncated(ui, name(r), font::footnote(), color::LABEL_2, ui.available_width(), false);
                    let (rect, _) = ui.allocate_exact_size(g.size(), egui::Sense::hover());
                    if crate::ui::button::name_link_at(ui, rect, ui.id().with(("label-link", r.id)), g, color::LABEL_2).clicked() {
                        out.act = Some(Act::Label(r.clone()));
                    }
                };
                if let Some(p) = &about.parent {
                    text(ui, "Part of ", color::LABEL_2);
                    link(ui, p, out);
                    if !about.sublabels.is_empty() {
                        text(ui, " · ", color::LABEL_3);
                    }
                }
                match about.sublabels.as_slice() {
                    [] => {}
                    [one] => {
                        text(ui, "Sublabel ", color::LABEL_2);
                        link(ui, one, out);
                    }
                    many => {
                        let resp = crate::ui::button::inline(ui, &format!("{} sublabels", many.len()));
                        crate::ui::menu::dropdown(&resp, 260.0, |m| {
                            m.scroll(320.0, |m| {
                                for r in many {
                                    if m.item(name(r)) {
                                        out.act = Some(Act::Label(r.clone()));
                                        m.close();
                                    }
                                }
                            })
                        });
                    }
                }
            });
        }
        if !about.profile.is_empty() {
            let id = egui::Id::new(("label-profile", about.id));
            let open = ui.data_mut(|d| d.get_temp::<bool>(id)).unwrap_or(false);
            let ink = egui::TextFormat::simple(font::footnote(), color::LABEL_2);
            let mut job = egui::text::LayoutJob::single_section(about.profile.clone(), ink.clone());
            job.wrap.max_width = ui.available_width();
            // The cut one reads as one run of prose, so its lines fill rather
            // than stop at the first paragraph's full stop.
            let mut cut = egui::text::LayoutJob::single_section(about.profile.split_whitespace().collect::<Vec<_>>().join(" "), ink);
            cut.wrap.max_width = job.wrap.max_width;
            cut.wrap.max_rows = 2;
            cut.wrap.overflow_character = Some('…');
            let cut = ui.fonts(|f| f.layout_job(cut));
            // Open, the whole profile scrolls under a cap so the run keeps its
            // room; shut, it is cut short and a click opens it.
            let (resp, more) = if open {
                let cap = ui.available_height() * 0.4;
                let r = egui::ScrollArea::vertical()
                    .id_salt(id)
                    .max_height(cap)
                    .min_scrolled_height(0.0)
                    .show(ui, |ui| ui.add(egui::Label::new(job).sense(egui::Sense::click())));
                (r.inner, true)
            } else {
                let elided = cut.elided;
                (ui.add(egui::Label::new(cut).sense(egui::Sense::click())), elided)
            };
            if more {
                let resp = resp
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_note(if open { "Show less" } else { "Read all" });
                if resp.clicked() {
                    ui.data_mut(|d| d.insert_temp(id, !open));
                }
            }
        }
    });
    ui.add_space(space::S2);
}

/// An artist or label window's id.
fn browse_window(win: u64) -> egui::Id {
    egui::Id::new(("browse-page", win))
}

/// How far a run window moves sideways (left, never past the screen's
/// edge) so a record sheet `sheet_w` wide fits at its right.
fn room_for_sheet(screen: egui::Rect, run: egui::Rect, sheet_w: f32) -> f32 {
    let gap = crate::ui::window::BESIDE_GAP;
    let short = screen.right() - gap - sheet_w - gap - run.right();
    short.max(screen.left() + gap - run.left()).min(0.0)
}

/// How long a window takes to spring into its new place.
const SPRING_SECS: f32 = 0.5;

/// Progress of that spring `t` seconds in: quick off the mark, a small
/// overshoot, then settled.
fn spring(t: f32) -> f32 {
    if t >= SPRING_SECS {
        return 1.0;
    }
    1.0 - (-12.0 * t).exp() * (14.0 * t).cos()
}

/// A window on its way `dx` sideways, handed out a frame's step at a time
/// (see `Window::nudge`).
#[derive(Default)]
pub(crate) struct Slide {
    dx: f32,
    since: Option<f64>,
    done: f32,
}

impl Slide {
    fn by(dx: f32) -> Self {
        Self { dx, ..Self::default() }
    }

    /// How far it still has to go.
    pub(crate) fn remaining(&self) -> f32 {
        self.dx - self.done
    }

    pub(crate) fn step(&mut self, ctx: &egui::Context) -> f32 {
        if self.dx == 0.0 {
            return 0.0;
        }
        ctx.request_repaint();
        let now = ctx.input(|i| i.time);
        // The first pass only starts the clock: a window opening on it takes
        // its opening place and would swallow the step.
        let Some(since) = self.since else {
            self.since = Some(now);
            return 0.0;
        };
        let t = (now - since) as f32;
        let at = self.dx * spring(t);
        let step = at - self.done;
        self.done = at;
        if t >= SPRING_SECS {
            *self = Self::default();
        }
        step
    }
}

impl App {
    /// The open run with this key: the latest one, or another window's.
    fn run(&self, key: u64) -> Option<&BrowsePanel> {
        self.browse_panel.iter().chain(&self.browse_open).find(|p| p.key == key)
    }

    fn run_mut(&mut self, key: u64) -> Option<&mut BrowsePanel> {
        self.browse_panel.iter_mut().chain(&mut self.browse_open).find(|p| p.key == key)
    }

    fn run_keys(&self) -> Vec<u64> {
        self.browse_open.iter().chain(&self.browse_panel).map(|p| p.key).collect()
    }

    fn take_run(&mut self, key: u64) -> Option<BrowsePanel> {
        if self.browse_panel.as_ref().is_some_and(|p| p.key == key) {
            return self.browse_panel.take();
        }
        let at = self.browse_open.iter().position(|p| p.key == key)?;
        Some(self.browse_open.remove(at))
    }

    /// Where the run last used stands while it is a window of its own, not a
    /// pane of the record sheet: what a sheet opening now must not cover.
    pub(crate) fn run_window_rect(&self, ctx: &egui::Context) -> Option<egui::Rect> {
        let p = self.run(self.browse_front).filter(|p| !p.in_sheet)?;
        egui::AreaState::load(ctx, browse_window(p.win)).map(|s| s.rect())
    }

    /// A record is about to show in the sheet: the run window last used
    /// springs aside so the two stand next to each other. A sheet already up
    /// and clear of it takes the new record where it stands.
    pub(crate) fn make_room_for_sheet(&mut self, ctx: &egui::Context, sheet: egui::Id, default_w: f32) {
        let Some((win, offset)) = self.run(self.browse_front).filter(|p| !p.in_sheet).map(|p| (p.win, p.offset)) else {
            return;
        };
        let shown = |id| ctx.memory(|m| m.areas().visible_last_frame(&egui::LayerId::new(egui::Order::Middle, id)));
        let rect = |id| egui::AreaState::load(ctx, id).map(|s| s.rect());
        let screen = ctx.screen_rect();
        let margin = ctx.style().spacing.window_margin.sum();
        // A run only now leaving the sheet has no window yet: it opens here.
        let run = rect(browse_window(win)).filter(|_| shown(browse_window(win))).unwrap_or_else(|| {
            egui::Rect::from_center_size(screen.center() + egui::vec2(offset, offset), egui::vec2(PANEL_W, PANEL_H) + margin)
        });
        let up = self.vinyl_sheet.as_ref().is_some_and(|s| !s.hidden) && shown(sheet);
        let at = rect(sheet).filter(|_| up);
        if at.is_some_and(|s| shown(browse_window(win)) && !s.x_range().intersects(run.x_range())) {
            return;
        }
        let dx = room_for_sheet(screen, run, at.map_or(default_w + margin.x, |s| s.width()));
        self.run_slide = Slide::by(dx);
        if let Some(s) = at {
            self.sheet_slide = Slide::by(run.right() + dx + crate::ui::window::BESIDE_GAP - s.left());
        }
    }

    /// Set a run aside for a reopen. A half-read one is dropped: its pages
    /// would land on nobody, and a fresh read is one request a page.
    fn park_run(&mut self, p: BrowsePanel) {
        if p.loading || p.reading() {
            return;
        }
        self.browse_kept.retain(|k| (k.thread, k.id) != (p.thread, p.id));
        self.browse_kept.push(p);
        if self.browse_kept.len() > 8 {
            self.browse_kept.remove(0);
        }
    }

    /// Make `panel` the latest run, under a key of its own, its window on
    /// top and a step off the others.
    fn adopt_panel(&mut self, mut panel: BrowsePanel) -> u64 {
        self.browse_serial += 1;
        let key = self.browse_serial;
        (panel.key, panel.win, panel.in_sheet) = (key, key, false);
        panel.offset = (self.browse_open.len() % 8) as f32 * CASCADE;
        self.browse_front = key;
        crate::ui::window::raise(&self.egui_ctx, browse_window(key));
        self.browse_panel = Some(panel);
        key
    }

    /// Bring up the run asked for when it is open or was earlier this
    /// session. The latest run keeps its window; one the record sheet holds
    /// as its pane is set aside. `id` 0 matches a label by name, as a label
    /// page is opened before its id is known.
    fn browse_restore(&mut self, thread: BrowseThread, id: u64, name: &str) -> bool {
        if let Some(p) = self.browse_panel.take() {
            if p.in_sheet {
                self.park_run(p);
            } else {
                self.browse_open.push(p);
            }
        }
        let same = |k: &BrowsePanel| k.thread == thread && if id == 0 { k.name == name } else { k.id == id };
        if let Some(i) = self.browse_open.iter().position(same) {
            let p = self.browse_open.remove(i);
            self.browse_front = p.key;
            crate::ui::window::raise(&self.egui_ctx, browse_window(p.win));
            self.browse_panel = Some(p);
            return true;
        }
        let Some(i) = self.browse_kept.iter().position(same) else {
            return false;
        };
        let p = self.browse_kept.remove(i);
        let key = self.adopt_panel(p);
        // The order or format setting may have changed while it was parked.
        self.adopt_run(key);
        true
    }

    /// Open the label page for the label of `release_id`. The label id rides
    /// the release detail, which is cached for any record whose sheet was
    /// opened — so this usually resolves without a request and spends its one
    /// paced call on the first page of the run. `hint` names the label until
    /// the detail corrects it.
    pub(crate) fn open_label_page(&mut self, release_id: u64, hint: Option<String>) {
        let name = hint.unwrap_or_else(|| "…".to_string());
        if self.browse_restore(BrowseThread::Label, 0, &name) {
            return;
        }
        let mut panel = BrowsePanel::new(BrowseThread::Label, 0, name);
        panel.loading = true;
        let key = self.adopt_panel(panel);
        let token = self.discogs_token();
        let db = self.db_path.clone();
        let tx = self.browse_tx.clone();
        let ctx = self.egui_ctx.clone();
        thread::spawn(move || {
            let client = discogs::Client::new(token);
            let id = release_id.to_string();
            let detail = Catalog::open(&db).ok().and_then(|cat| {
                if let Ok(Some(d)) = cat.cached_release(&id) {
                    return Some(d);
                }
                cat.release_cached_or(&id, || client.fetch_release(&id))
                    .ok()
            });
            let (label_id, label_name) = match &detail {
                Some(d) => (d.label_ids.first().copied(), d.label.clone()),
                None => (None, None),
            };
            let Some(label_id) = label_id else {
                let _ = tx.send(BrowseFetched {
                    key,
                    thread: BrowseThread::Label,
                    id: 0,
                    name: label_name,
                    page: 1,
                    result: Err("Discogs lists no label for this record.".to_string()),
                    kin: None,
                    about: None,
                });
                ctx.request_repaint();
                return;
            };
            read_run(key, &db, client, BrowseThread::Label, label_id, label_name, &tx, &ctx);
        });
    }

    /// Open the browse page on an artist's or label's run. The id is known up
    /// front (it comes from a credit or a Discogs name search hit), so this
    /// spends its one paced call straight on the first page of the run, which
    /// is then read whole (see [`read_run`]).
    pub(crate) fn open_run_page(&mut self, thread: BrowseThread, id: u64, name: String) {
        if self.browse_restore(thread, id, &name) {
            return;
        }
        let mut panel = BrowsePanel::new(thread, id, name);
        panel.loading = true;
        let key = self.adopt_panel(panel);
        let token = self.discogs_token();
        let tx = self.browse_tx.clone();
        let ctx = self.egui_ctx.clone();
        let db = self.db_path.clone();
        thread::spawn(move || read_run(key, &db, discogs::Client::new(token), thread, id, None, &tx, &ctx));
    }

    /// Rebuild the run's rows from every page read so far: one list, one
    /// row per record across pages, in the order the setting asks for (by
    /// date for a label, which has no other names).
    fn adopt_run(&mut self, key: u64) {
        let Some(panel) = self.run(key) else {
            return;
        };
        let mut pages: Vec<(&u32, &BrowsePage)> = panel.cache.iter().collect();
        pages.sort_by_key(|(n, _)| **n);
        let all = BrowsePage {
            pages: 1,
            items: panel.items,
            releases: pages.into_iter().flat_map(|(_, p)| p.releases.iter().cloned()).collect(),
        };
        let mut rows = crate_rows(&all, &self.vinyl_owned, &self.vinyl_wanted, &self.config);
        let (own, kin) = panel.names();
        let by_alias = panel.thread == BrowseThread::Artist && self.config.artist_run_by_alias;
        sort_run(&mut rows, by_alias, &own, &kin);
        if let Some(panel) = self.run_mut(key) {
            panel.releases = rows;
        }
    }

    /// One reply of a run's read (see [`read_run`]): the label's detail, an
    /// artist's kin, or a page of the run parked in the cache and the rows
    /// rebuilt from every page read so far.
    fn adopt_run_reply(&mut self, msg: BrowseFetched) {
        let key = msg.key;
        let Some(panel) = self.run_mut(key) else {
            return;
        };
        // A label page opened from a record learns its id and name from
        // the first reply.
        if msg.id != 0 {
            panel.id = msg.id;
        }
        if let Some(name) = msg.name.filter(|n| !n.trim().is_empty()) {
            panel.name = name;
        }
        if msg.about.is_some() {
            panel.about = msg.about;
            return;
        }
        if let Some(kin) = msg.kin {
            if panel.family.is_empty() {
                let me = discogs::NamedRef { id: kin.id, name: kin.name.clone() };
                panel.family = std::iter::once((me, false))
                    .chain(kin.aliases.iter().map(|a| (a.clone(), false)))
                    .chain(kin.groups.iter().map(|g| (g.clone(), true)))
                    .collect();
            }
            panel.kin = Some(kin);
            self.adopt_run(key);
            return;
        }
        match msg.result {
            Ok(page) => {
                if msg.page == 1 {
                    panel.run_pages = page.pages.max(1);
                    panel.items = page.items;
                    panel.loading = false;
                }
                panel.cache.insert(msg.page, page);
                self.adopt_run(key);
            }
            // The first page failing is the run failing; a later one leaves
            // the rows read so far, and says so.
            Err(e) if msg.page == 1 => {
                panel.loading = false;
                panel.error = Some(e);
            }
            Err(e) => self.status = format!("Couldn't load every release: {e}"),
        }
    }

    /// Rebuild every open run's rows from its cache — for when the "Release
    /// formats" setting changes under an open run, so the rows follow the
    /// setting without a refetch.
    pub(crate) fn refilter_browse_page(&mut self) {
        for key in self.run_keys() {
            self.adopt_run(key);
        }
    }

    /// Adopt finished browse-page fetches onto the panel that asked.
    pub(crate) fn poll_browse_page(&mut self) {
        while let Ok(msg) = self.browse_rx.try_recv() {
            let Some(panel) = self.run(msg.key) else {
                continue;
            };
            // A label page opened by name has no id until its first page
            // lands.
            let first_of_run = panel.id == 0 && msg.page == 1;
            if msg.thread != panel.thread || !(msg.id == panel.id || first_of_run) {
                continue;
            }
            self.adopt_run_reply(msg);
        }
    }

    /// Draw every run that is a window of its own.
    pub(crate) fn draw_browse_page(&mut self, ctx: &egui::Context) {
        // A run the record sheet shows as its pane (see `draw_vinyl_sheet`)
        // is the sheet's until the sheet goes, never also a window. A run
        // standing as a window stays up beside a record opened from it.
        let sheet_pane = self.vinyl_sheet.as_ref().filter(|s| !s.hidden).map(|s| s.pane);
        if let Some(p) = self.browse_panel.as_mut() {
            p.in_sheet = sheet_pane.is_some_and(|pane| p.in_sheet || pane == crate::vinyl_sheet::SheetPane::Run);
        }
        for key in self.run_keys() {
            if self.run(key).is_some_and(|p| !p.in_sheet) {
                self.draw_run_window(key, ctx);
            }
        }
    }

    fn draw_run_window(&mut self, key: u64, ctx: &egui::Context) {
        let Some(snap) = self.browse_snapshot(key) else {
            return;
        };
        let Some((win, offset, playable)) = self.run(key).map(|p| (p.win, p.offset, !p.releases.is_empty())) else {
            return;
        };
        let front = self.browse_front == key;
        let mut out = BrowseOut::default();
        let mut open = true;
        let mut shuffle = false;
        let title = crate::ui::icon_text(thread_icon(snap.thread), &snap.name, crate::ui::tokens::font::title());
        crate::ui::window::Window::new(title)
            .id(browse_window(win))
            .open(&mut open)
            .resizable_height()
            .default_width(PANEL_W)
            .default_height(PANEL_H)
            .offset(egui::vec2(offset, offset))
            .nudge(if front { self.run_slide.step(ctx) } else { 0.0 })
            .mark(crate::ui::window::Mark {
                glyph: crate::ui::phosphor_icons::named(crate::ui::phosphor_icons::app::SHUFFLE),
                tip: "Play a random song",
                enabled: playable,
                busy: front && self.vinyl_sheet.as_ref().is_some_and(|s| s.shuffle > 0),
                clicked: &mut shuffle,
            })
            .show(ctx, |ui| {
                ui.set_min_width(PANEL_W);
                ui.set_max_width(PANEL_W);
                // The alias bar: every other name the artist records under,
                // one press from its run, the way the record sheet offers
                // its artists and label.
                if snap.family.len() > 1 {
                    use crate::ui::phosphor_icons::{app, named};
                    let segments: Vec<crate::ui::button::Segment> = snap
                        .family
                        .iter()
                        .map(|(n, group)| crate::ui::button::Segment {
                            icon: named(if *group { app::USERS } else { app::USER }),
                            label: n,
                            tip: "",
                        })
                        .collect();
                    ui.add_space(crate::ui::tokens::space::S2);
                    if let Some(i) = crate::ui::button::segmented_scroll(ui, "browse-family", snap.at, &segments) {
                        out.act = Some(Act::Name(i));
                    }
                    ui.add_space(crate::ui::tokens::space::S2);
                    ui.separator();
                }
                Self::browse_rows_ui(ui, &snap, &mut out);
            });
        if !open {
            self.take_run(key);
            return;
        }
        if shuffle {
            self.browse_front = key;
            self.shuffle_run(5, ctx);
        }
        self.browse_apply(ctx, key, out);
    }

    /// A row of the run opened as the record sheet.
    fn open_run_row(&mut self, r: &BrowseRelease, ctx: &egui::Context) {
        let (artist, title) = crate::dig::row_artist_title(r);
        let sub = dots(&[
            r.year.filter(|y| *y > 0).map(|y| y.to_string()).as_deref(),
            (!r.format.trim().is_empty()).then_some(r.format.as_str()),
        ]);
        let thumb = (!r.thumb_url.trim().is_empty()).then(|| r.thumb_url.clone());
        self.open_release_sheet(r.release_id, artist, title, sub, thumb, ctx);
    }

    /// Play a random song off a random record of the whole open run, from
    /// the bottom bar with the sheet unseen, the way a tracklist line plays
    /// (see `pending_play`). `tries`: how many records it may still draw
    /// when one turns out to have nothing to play.
    pub(crate) fn shuffle_run(&mut self, tries: u8, ctx: &egui::Context) {
        let Some(r) = self
            .run(self.browse_front)
            .filter(|p| !p.releases.is_empty())
            .map(|p| p.releases[crate::player::random_index(p.releases.len())].clone())
        else {
            return;
        };
        self.open_run_row(&r, ctx);
        // Played unseen, so nothing moves aside for it.
        self.run_slide = Slide::default();
        if let Some(sheet) = self.vinyl_sheet.as_mut().filter(|s| s.release_id == r.release_id) {
            sheet.pending_play = true;
            sheet.hidden = true;
            sheet.shuffle = tries;
        }
    }

    /// The open run as the rows draw it: whose, which page, and each row
    /// with its shelf marks and whatever sleeve is decoded already.
    pub(crate) fn browse_snapshot(&self, key: u64) -> Option<BrowseSnap> {
        let panel = self.run(key)?;
        let (name, loading, error) = (panel.name.clone(), panel.loading, panel.error.clone());
        let thread = panel.thread;
        let (own, kin) = panel.names();
        // The run is one sorted list, narrowed by the find field, shown a
        // page at a time.
        let hits: Vec<(usize, &BrowseRelease)> =
            panel.releases.iter().enumerate().filter(|(_, r)| found(r, &panel.find)).collect();
        let pages = (hits.len().max(1) as u32).div_ceil(RUN_PAGE as u32);
        let page = panel.page.clamp(1, pages);
        let shown = hits.into_iter().skip((page as usize - 1) * RUN_PAGE).take(RUN_PAGE);
        // Snapshot the rows, then fill sleeves through the shared URL cache
        // (`dig_cover` needs `&mut self`, so two passes like the versions
        // panel).
        let specs: Vec<(usize, String, u64, String, String, String, bool, Option<String>)> = shown
            .map(|(index, r)| {
                let (artist, title) = crate::dig::row_artist_title(r);
                // A label panel has no kin, so only an artist's rows can
                // come out an alias.
                let alias = match credit_of(&artist, &own, &kin) {
                    Credit::Alias(a) => Some(a.to_string()),
                    _ => None,
                };
                let imprint = match thread {
                    // A label page is the imprint; naming it on every row
                    // says nothing. An artist's run hops labels, so there it
                    // is the row's most telling fact after the year.
                    BrowseThread::Label => r.catno.trim().to_string(),
                    BrowseThread::Artist => {
                        crate::util::imprint(non_empty(&r.label).as_deref(), non_empty(&r.catno).as_deref())
                            .unwrap_or_default()
                    }
                };
                let sub = dots(&[
                    r.year.filter(|y| *y > 0).map(|y| y.to_string()).as_deref(),
                    (!r.format.trim().is_empty()).then_some(r.format.as_str()),
                    (!imprint.is_empty()).then_some(imprint.as_str()),
                ]);
                (
                    index,
                    r.thumb_url.clone(),
                    r.release_id,
                    crate::dig::strip_disambiguator(&artist).to_string(),
                    title,
                    sub,
                    thread == BrowseThread::Artist && !r.main,
                    alias,
                )
            })
            .collect();
        let shown_release = self.vinyl_sheet.as_ref().map(|s| s.release_id);
        let mut rows: Vec<BrowseRow> = Vec::with_capacity(specs.len());
        for (index, thumb, release_id, artist, title, sub, remix, alias) in specs {
            // By record, not pressing: the run may list another pressing of a
            // record you own.
            let owned = self.owns_record(release_id, &artist, &title);
            let wanted = self.wants_record(release_id, &artist, &title);
            let pending = self.vinyl_pending(VinylList::Wantlist, release_id).is_some();
            // Only what's already decoded is read here; the rows on screen
            // ask for theirs as they draw (`want_covers`), so a hundred-row
            // page doesn't start a hundred downloads for the eight it shows.
            let thumb = (!thumb.trim().is_empty()).then_some(thumb);
            let cover = thumb.as_ref().and_then(|u| match self.dig_covers.get(u) {
                Some(ThumbState::Ready(t)) => t.clone(),
                _ => None,
            });
            rows.push(BrowseRow {
                index,
                cover,
                thumb,
                artist,
                title,
                sub,
                remix,
                alias,
                owned,
                wanted,
                pending,
                shown: shown_release == Some(release_id),
            });
        }

        Some(BrowseSnap {
            key,
            find: panel.find.clone(),
            thread,
            name,
            page,
            pages,
            loading,
            error,
            rows,
            reading: panel.reading(),
            cut: (panel.run_pages > RUN_MAX_PAGES)
                .then(|| (panel.cache.values().map(|p| p.releases.len()).sum(), panel.items)),
            by_alias: self.config.artist_run_by_alias,
            family: panel
                .family
                .iter()
                .map(|(r, g)| (crate::dig::strip_disambiguator(&r.name).to_string(), *g))
                .collect(),
            at: panel.family.iter().position(|(r, _)| r.id == panel.id),
            about: panel.about.clone(),
        })
    }

    /// The run's find field, rows and pager, drawn in whatever frame holds
    /// them: the browse window, or the record sheet's run pane. The list takes
    /// the height it is given, the pager on its bottom edge.
    pub(crate) fn browse_rows_ui(ui: &mut egui::Ui, snap: &BrowseSnap, out: &mut BrowseOut) {
        let (thread, page, pages, loading) = (snap.thread, snap.page, snap.pages, snap.loading);
        let (error, rows) = (&snap.error, &snap.rows);
        // A label's header sits right under the title, into its clearance.
        ui.add_space(if snap.about.is_some() { -crate::ui::tokens::space::S2 } else { 6.0 });
        if let Some(e) = &error {
            ui.label(egui::RichText::new(e).weak());
            ui.add_space(4.0);
            return;
        }
        if let Some(about) = &snap.about {
            label_about_ui(ui, about, out);
        }
        let mut find = snap.find.clone();
        let field = crate::ui::field::Field::singleline(&mut find)
            .hint("Search")
            .width(ui.available_width() - crate::ui::field::margin().sum().x);
        if ui.add(field).changed() {
            out.act = Some(Act::Find(find));
        }
        ui.add_space(crate::ui::tokens::space::S3);
        if loading && rows.is_empty() {
            for i in 0..3 {
                crate::ui::ghost_row(ui, THUMB, THUMB, i);
                ui.add_space(crate::ui::tokens::space::S2);
                ui.separator();
                ui.add_space(crate::ui::tokens::space::S2);
            }
            return;
        }
        if rows.is_empty() {
            let none = if snap.find.trim().is_empty() { "No records" } else { "No matches" };
            ui.label(egui::RichText::new(none).weak());
        }
        let list = |ui: &mut egui::Ui, out: &mut BrowseOut| {
        let area = egui::ScrollArea::vertical().id_salt((thread as u8, &snap.name));
        area.show(ui, |ui| {
                for r in rows {
                    // Acts name the release in the panel, not the row on
                    // the page.
                    let i = r.index;
                    let bg = ui.painter().add(egui::Shape::Noop);
                    let row = ui.horizontal(|ui| {
                        let (trect, tresp) = ui.allocate_exact_size(
                            egui::vec2(THUMB, THUMB),
                            egui::Sense::click(),
                        );
                        if r.cover.is_none() && ui.is_rect_visible(trect) {
                            if let Some(u) = &r.thumb {
                                out.want_covers.push(u.clone());
                            }
                        }
                        crate::ui::cover::paint_at(ui, trect, r.cover.as_ref(), 4.0, Some(THUMB * 0.45));
                        let tresp = tresp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_note("Open the record");
                        if tresp.hovered() {
                            out.hover_row = Some(i);
                        }
                        if tresp.clicked() {
                            out.act = Some(Act::Open(i));
                        }
                        ui.add_space(8.0);
                        // The buttons claim their width first, from
                        // the right, so the text column gets what is
                        // left and cuts its title there: a long title
                        // would otherwise run under the buttons and
                        // widen the window, for good (egui keeps the
                        // widest width a window's content ever took).
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                // Same square as the heart beside it,
                                // so the pair reads as one control row.
                                if crate::ui::icon::glyph_button(ui, "🔍", true)
                                    .on_hover_note("Dig from this record")
                                    .clicked()
                                {
                                    out.act = Some(Act::Dig(i));
                                }
                                let parked = r.owned || r.wanted;
                                if crate::ui::icon::shelf_button(
                                    ui,
                                    VinylList::Wantlist,
                                    false,
                                    "",
                                    !parked && !r.pending,
                                )
                                .on_hover_note("Add to your Discogs wantlist")
                                .clicked()
                                {
                                    out.act = Some(Act::Want(i));
                                }
                                ui.with_layout(
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.y = 1.0;
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            // What follows the title on its
                                            // line, reserved before the title
                                            // is cut: a shelf mark and the
                                            // remix tag.
                                            let marks = [
                                                (r.owned, VinylList::Collection),
                                                (!r.owned && r.wanted, VinylList::Wantlist),
                                            ];
                                            let remix = r.remix.then(|| {
                                                egui::WidgetText::from(
                                                    egui::RichText::new("REMIX")
                                                        .small()
                                                        .color(egui::Color32::from_gray(140)),
                                                )
                                                .into_galley(
                                                    ui,
                                                    Some(egui::TextWrapMode::Extend),
                                                    f32::INFINITY,
                                                    egui::TextStyle::Small,
                                                )
                                            });
                                            let reserve = marks
                                                .iter()
                                                .filter(|(show, _)| *show)
                                                .count() as f32
                                                * (14.0 + 6.0)
                                                + remix.as_ref().map_or(0.0, |g| g.size().x + 6.0);
                                            // A record under another of the
                                            // artist's names wears that name
                                            // as a pill where the credit
                                            // would read.
                                            let line = match &r.alias {
                                                Some(a) => {
                                                    crate::ui::chip::tag(ui, a);
                                                    r.title.clone()
                                                }
                                                None => format!("{} — {}", r.artist, r.title),
                                            };
                                            let t = ui
                                                .scope(|ui| {
                                                    ui.set_max_width(
                                                        (ui.available_width() - reserve).max(0.0),
                                                    );
                                                    ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new(line).strong(),
                                                        )
                                                        .truncate()
                                                        .sense(egui::Sense::click()),
                                                    )
                                                })
                                                .inner
                                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                .on_hover_note("Open the record");
                                            if t.clicked() {
                                                out.act = Some(Act::Open(i));
                                            }
                                            // Your shelves, marked: the mark
                                            // itself, solid, in the row's quiet ink.
                                            for (show, list) in marks {
                                                if show {
                                                    let (rect, _) = ui.allocate_exact_size(
                                                        egui::vec2(14.0, 14.0),
                                                        egui::Sense::hover(),
                                                    );
                                                    crate::ui::icon::shelf(
                                                        ui.painter(),
                                                        rect.center(),
                                                        5.5,
                                                        egui::Color32::from_gray(150),
                                                        true,
                                                        list,
                                                    );
                                                }
                                            }
                                            if let Some(g) = remix {
                                                ui.add(egui::Label::new(g));
                                            }
                                        });
                                        if !r.sub.is_empty() {
                                            // Cut, never widen: a long catalogue
                                            // line would push the frame out.
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(&r.sub).small().weak(),
                                                )
                                                .truncate(),
                                            );
                                        }
                                    },
                                );
                            },
                        );
                    });
                    if r.shown {
                        ui.painter().set(
                            bg,
                            egui::Shape::rect_filled(
                                row.response.rect.expand(crate::ui::tokens::space::S2),
                                crate::ui::tokens::radius::SM,
                                egui::Color32::from_white_alpha(10),
                            ),
                        );
                    }
                    ui.add_space(crate::ui::tokens::space::S2);
                    ui.separator();
                    ui.add_space(crate::ui::tokens::space::S2);
                }
            });
        };
        // Pager, when the run outgrows one page; an artist's run always has
        // its order to choose, so its row is always there.
        let pager = |ui: &mut egui::Ui, out: &mut BrowseOut| {
            if pages <= 1 && thread != BrowseThread::Artist {
                return;
            }
            // At its buttons' height, so it never reaches past a held frame.
            crate::ui::control_row(ui, |ui| ui.horizontal(|ui| {
                if thread == BrowseThread::Artist {
                    let order = [
                        crate::ui::button::Segment { icon: "", label: "By date", tip: "One timeline, oldest first" },
                        crate::ui::button::Segment {
                            icon: "",
                            label: "By alias",
                            tip: "Their own records first, then each other name they record under",
                        },
                    ];
                    if let Some(i) = crate::ui::button::segmented(ui, Some(snap.by_alias as usize), &order) {
                        out.act = Some(Act::Sort(i == 1));
                    }
                }
                if pages > 1 {
                    if ui
                        .add_enabled(page > 1 && !loading, egui::Button::new("←"))
                        .on_hover_note("Previous page")
                        .clicked()
                    {
                        out.act = Some(Act::Page(page - 1));
                    }
                    if ui
                        .add_enabled(page < pages && !loading, egui::Button::new("→"))
                        .on_hover_note("Next page")
                        .clicked()
                    {
                        out.act = Some(Act::Page(page + 1));
                    }
                    ui.label(egui::RichText::new(format!("Page {page} of {pages}")).weak());
                }
                if let Some((read, items)) = snap.cut {
                    ui.label(egui::RichText::new(format!("First {read} of {items} releases")).weak());
                }
                // After the label, so the page number holds still
                // while a page loads.
                if loading {
                    ui.spinner();
                }
                if snap.reading {
                    ui.spinner();
                    ui.label(egui::RichText::new("Loading more…").weak());
                }
            }));
            // The footer's hairline, over the pager: drawn after the row,
            // which in the pinned (bottom-up) layout puts it above.
            ui.separator();
        };
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            pager(ui, out);
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| list(ui, out));
        });
    }

    /// What the rows asked for: sleeves to fetch, a record to open, want
    /// or dig, a page turn, and the hovered row's detail warmed.
    pub(crate) fn browse_apply(&mut self, ctx: &egui::Context, key: u64, out: BrowseOut) {
        // Sleeves for the rows that were on screen, requested once the frame
        // has released its borrows. CDN downloads, outside the request pace.
        for u in out.want_covers {
            self.dig_cover(&u);
        }
        let Some((thread, in_sheet)) = self.run(key).map(|p| (p.thread, p.in_sheet)) else {
            return;
        };
        // The run last used is the one a record sheet opens beside.
        if out.act.is_some() {
            self.browse_front = key;
        }
        // Resting on a row: have its tracklist ready before the click.
        let warm = out
            .hover_row
            .and_then(|i| self.run(key).and_then(|p| p.releases.get(i)))
            .map(|r| r.release_id);
        let row_of = |i: usize| -> Option<&BrowseRelease> {
            self.run(key).and_then(|p| p.releases.get(i))
        };
        match out.act {
            Some(Act::Open(i)) => {
                if let Some(r) = row_of(i).cloned() {
                    // A run read in the sheet's pane stands up as a window of
                    // its own, so it stays beside the record opened from it.
                    if in_sheet {
                        if let Some(p) = self.run_mut(key) {
                            p.in_sheet = false;
                        }
                        self.set_sheet_pane(crate::vinyl_sheet::SheetPane::Tracks);
                    }
                    self.open_run_row(&r, ctx);
                }
            }
            Some(Act::Want(i)) => {
                if let Some(r) = row_of(i).cloned() {
                    let (artist, title) = crate::dig::row_artist_title(&r);
                    let edit = VinylEdit::Want {
                        release_ids: vec![r.release_id],
                        label: format!("{artist} — {title}"),
                    };
                    self.request_vinyl_edit(ctx.clone(), edit);
                }
            }
            Some(Act::Dig(i)) => {
                if let Some(r) = row_of(i).cloned() {
                    let (artist, title) = crate::dig::row_artist_title(&r);
                    let sub = dots(&[
                        r.year.filter(|y| *y > 0).map(|y| y.to_string()).as_deref(),
                        (!r.format.trim().is_empty()).then_some(r.format.as_str()),
                    ]);
                    // A label page knows the imprint; an artist's row carries
                    // its own, when Discogs listed one.
                    let label_name = match thread {
                        BrowseThread::Label => self
                            .run(key)
                            .map(|p| p.name.clone())
                            .filter(|n| n != "…"),
                        BrowseThread::Artist => {
                            Some(r.label.trim().to_string()).filter(|l| !l.is_empty())
                        }
                    };
                    let thumb = (!r.thumb_url.trim().is_empty()).then(|| r.thumb_url.clone());
                    self.start_dig_release(r.release_id, artist, title, label_name, sub, thumb);
                    self.show_dig_window();
                }
            }
            Some(Act::Page(p)) => {
                if let Some(panel) = self.run_mut(key) {
                    panel.page = p;
                }
            }
            Some(Act::Find(find)) => {
                if let Some(panel) = self.run_mut(key) {
                    panel.find = find;
                    panel.page = 1;
                }
            }
            // Another of the artist's names takes this frame's place.
            Some(Act::Name(i)) => {
                let Some(old) = self.take_run(key) else {
                    return;
                };
                let (family, win, offset) = (old.family.clone(), old.win, old.offset);
                self.park_run(old);
                if let Some((r, _)) = family.get(i).cloned() {
                    self.open_run_page(BrowseThread::Artist, r.id, crate::dig::strip_disambiguator(&r.name).to_string());
                    if let Some(p) = self.browse_panel.as_mut() {
                        (p.family, p.win, p.offset, p.in_sheet) = (family, win, offset, in_sheet);
                        crate::ui::window::raise(ctx, browse_window(win));
                    }
                }
            }
            Some(Act::Label(r)) => {
                // Asked from a window, it opens as one, not in a sheet that
                // happens to be showing another run.
                use crate::vinyl_sheet::SheetPane;
                if !in_sheet && self.vinyl_sheet.as_ref().is_some_and(|s| s.pane == SheetPane::Run) {
                    self.set_sheet_pane(SheetPane::Tracks);
                }
                self.open_run_page(BrowseThread::Label, r.id, r.name)
            }
            Some(Act::Sort(by_alias)) => {
                self.config.artist_run_by_alias = by_alias;
                self.save_config();
                self.refilter_browse_page();
            }
            None => {}
        }
        if let Some(id) = warm {
            self.warm_release_detail(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(id: u64, artist: &str, title: &str, format: &str) -> BrowseRelease {
        BrowseRelease {
            release_id: id,
            title: title.into(),
            artist: artist.into(),
            year: Some(2019),
            format: format.into(),
            format_known: true,
            label: "Nightime Drama".into(),
            catno: "NTD010".into(),
            thumb_url: String::new(),
            main: true,
            genres: Vec::new(),
            styles: Vec::new(),
        }
    }

    /// The screenshot case: Discogs lists the test pressing of Night Drive EP
    /// ahead of the standard 12" the collection holds. The collapsed row has
    /// to be the owned pressing, not whichever came first.
    #[test]
    fn crate_rows_keep_the_shelved_pressing_of_a_record() {
        let page = BrowsePage {
            pages: 1,
            items: 3,
            releases: vec![
                release(1, "Various", "Night Drive EP", "12\", EP, TP"),
                release(2, "Various", "Night Drive EP", "12\", EP"),
                release(3, "Trinity", "Cascade Drive", "12\""),
            ],
        };
        let cfg = crate::config::Config::default();
        let owned: HashSet<u64> = [2].into_iter().collect();
        let rows = crate_rows(&page, &owned, &HashSet::new(), &cfg);
        let ids: Vec<u64> = rows.iter().map(|r| r.release_id).collect();
        assert_eq!(ids, vec![2, 3], "owned pressing wins, order of first sight kept");

        // A wanted pressing wins over an unshelved one, but not over an owned one.
        let wanted: HashSet<u64> = [1].into_iter().collect();
        let rows = crate_rows(&page, &HashSet::new(), &wanted, &cfg);
        assert_eq!(rows[0].release_id, 1);
        let rows = crate_rows(&page, &owned, &wanted, &cfg);
        assert_eq!(rows[0].release_id, 2);

        // Nothing shelved: first listed stands, as before.
        let rows = crate_rows(&page, &HashSet::new(), &HashSet::new(), &cfg);
        assert_eq!(rows[0].release_id, 1);
    }

    /// A records-only collector's config: everything but vinyl hidden.
    fn vinyl_only() -> crate::config::Config {
        use crate::config::ReleaseMedium;
        let mut cfg = crate::config::Config::default();
        for m in [ReleaseMedium::Cd, ReleaseMedium::Digital, ReleaseMedium::Cassette] {
            cfg.set_release_medium_shown(m, false);
        }
        cfg
    }

    /// The page follows the release picker's "Release formats" setting: with
    /// nothing hidden every row shows; hide CDs and digital and they drop out
    /// of the run; a master row with no format of its own stays either way.
    #[test]
    fn crate_rows_follow_the_release_formats_setting() {
        let mut master = release(4, "Trinity", "Cascade Drive", "");
        master.format_known = false;
        let page = BrowsePage {
            pages: 1,
            items: 4,
            releases: vec![
                release(1, "Trinity", "Night Drive EP", "12\", EP"),
                release(2, "Trinity", "Night Drive EP", "CD, EP"),
                release(3, "Trinity", "Faceshift", "2xFile, MP3, EP"),
                master,
            ],
        };
        let none = HashSet::new();
        let ids = |cfg: &crate::config::Config| -> Vec<u64> {
            crate_rows(&page, &none, &none, cfg)
                .iter()
                .map(|r| r.release_id)
                .collect()
        };
        assert_eq!(
            ids(&crate::config::Config::default()),
            vec![1, 3, 4],
            "nothing hidden: every format shows, one row per work"
        );
        assert_eq!(ids(&vinyl_only()), vec![1, 4], "CDs and files hidden, master kept");
        let mut cd_only = crate::config::Config::default();
        cd_only.set_release_medium_shown(crate::config::ReleaseMedium::Vinyl, false);
        cd_only.set_release_medium_shown(crate::config::ReleaseMedium::Digital, false);
        assert_eq!(ids(&cd_only), vec![2, 4], "the CD pressing stands in for the work");
    }

    /// The Duty Cycle case: a label whose whole run is digital, read by a
    /// records-only collector. The filter would leave the page blank, so every
    /// format is shown instead; a page with any record on it still shows only
    /// the records.
    #[test]
    fn room_for_sheet_moves_the_run_only_as_far_as_it_must() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440.0, 900.0));
        let run = |left: f32| egui::Rect::from_min_size(egui::pos2(left, 150.0), egui::vec2(580.0, 600.0));
        // Centred: over by what the sheet and its gaps lack at the right.
        assert_eq!(room_for_sheet(screen, run(430.0), 648.0), -242.0);
        // Already clear of the sheet: left alone.
        assert_eq!(room_for_sheet(screen, run(100.0), 648.0), 0.0);
        // A screen too narrow for both: to the edge, no further.
        let narrow = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1100.0, 680.0));
        assert_eq!(room_for_sheet(narrow, run(260.0), 648.0), -248.0);
    }

    /// Discogs lists a run by role, each group starting over at the first
    /// year; by date the groups interleave into one timeline, by alias the
    /// artist's own records lead, then each other name A to Z, then others'.
    #[test]
    fn find_wants_every_word_somewhere_in_the_row() {
        let r = release(1, "Trinity", "Night Drive EP", "12");
        assert!(found(&r, ""));
        assert!(found(&r, "drive ntd010 2019"));
        assert!(!found(&r, "drive cascade"));
    }

    #[test]
    fn spring_overshoots_a_little_then_settles() {
        assert_eq!(spring(0.0), 0.0);
        let peak = (0..50).map(|i| spring(i as f32 / 100.0)).fold(0.0, f32::max);
        assert!(peak > 1.02 && peak < 1.15, "{peak}");
        assert_eq!(spring(SPRING_SECS), 1.0);
    }

    #[test]
    fn sort_run_orders_the_whole_run() {
        let row = |id, artist: &str, title: &str, year| BrowseRelease {
            year: Some(year),
            ..release(id, artist, title, "12\"")
        };
        let ids = |rows: &[BrowseRelease]| rows.iter().map(|r| r.release_id).collect::<Vec<_>>();
        let kin = vec!["AFX".to_string(), "Polygon Window".to_string()];
        let mut rows = vec![
            row(1, "Aphex Twin", "On", 1993),
            row(2, "AFX*", "Analord 01", 2005),
            row(3, "Aphex Twin", "Syro", 2014),
            row(4, "Mescalinum United", "We Have Arrived", 1992),
            row(5, "Polygon Window", "Surfing On Sine Waves", 1993),
            row(6, "Aphex Twin", "Undated", 0),
        ];
        sort_run(&mut rows, false, "Aphex Twin", &kin);
        assert_eq!(ids(&rows), [4, 1, 5, 2, 3, 6]);
        sort_run(&mut rows, true, "Aphex Twin", &kin);
        assert_eq!(ids(&rows), [1, 3, 6, 2, 5, 4]);
    }

    /// A name variation's `*` and a disambiguating `(2)` are Discogs's
    /// marks, not the name; a stranger's name variation is still a stranger.
    #[test]
    fn credit_of_reads_names_the_way_discogs_writes_them() {
        let kin = vec!["Point Blank (2)".to_string(), "AFX".to_string()];
        assert!(matches!(credit_of("Swag", "Swag", &kin), Credit::Own));
        assert!(matches!(credit_of("afx*", "Aphex Twin", &kin), Credit::Alias(a) if a == "AFX"));
        assert!(matches!(credit_of("Point Blank", "Swag", &kin), Credit::Alias(a) if a == "Point Blank"));
        assert!(matches!(credit_of("The Bobby Hughes Experience*", "Swag", &kin), Credit::Other));
    }

    #[test]
    fn crate_rows_show_every_format_when_a_run_has_no_records() {
        let cfg = vinyl_only();
        let digital = BrowsePage {
            pages: 1,
            items: 3,
            releases: vec![
                release(1, "Polyplay", "Resolve", "2xFile, MP3, EP, 320 kbps"),
                release(2, "Polyplay", "Faceshift", "4xFile, WAV, EP"),
                release(3, "Polyplay", "Resolve", "2xFile, MP3, EP, 320 kbps"),
            ],
        };
        let rows = crate_rows(&digital, &HashSet::new(), &HashSet::new(), &cfg);
        let ids: Vec<u64> = rows.iter().map(|r| r.release_id).collect();
        assert_eq!(ids, vec![1, 2], "digital rows shown, still one per work");

        let mixed = BrowsePage {
            pages: 1,
            items: 2,
            releases: vec![
                release(1, "Polyplay", "Resolve", "2xFile, MP3, EP"),
                release(2, "Polyplay", "Faceshift", "12\", EP"),
            ],
        };
        let rows = crate_rows(&mixed, &HashSet::new(), &HashSet::new(), &cfg);
        let ids: Vec<u64> = rows.iter().map(|r| r.release_id).collect();
        assert_eq!(ids, vec![2], "a run with a record on it keeps the format filter");

        let empty = BrowsePage { pages: 1, items: 0, releases: Vec::new() };
        assert!(crate_rows(&empty, &HashSet::new(), &HashSet::new(), &cfg).is_empty());
    }
}
