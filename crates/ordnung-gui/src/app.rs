//! Split out of `main.rs`; part of the GUI `App`.
use super::*;
use crate::pick;
use crate::ui::choices::{choices, Choice};
use crate::ui::phosphor_icons::{app as icons, named};
use crate::ui::tokens::{color, font, space};
use ordnung_rbdb::edit;

/// How long the toolbar search box waits for typing to stop before rebuilding
/// its suggestion list (see `App::search_apply_at`). Short enough to feel
/// immediate — comfortably under the ~200 ms gap that reads as a pause — while
/// collapsing the keystrokes within a typed word into a single rebuild. The
/// table's own filter box needs no debounce: it narrows rows held in memory
/// (see `load_rows`) and applies on the keystroke.
pub(crate) const SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);
/// Decoder threads behind the vinyl cover wall; see `spawn_vinyl_cover_loader`.
const VINYL_COVER_WORKERS: usize = 4;
/// The toolbar search field's floor: the counts slot gives up its spare
/// width, then the history arrows their place, before the field goes under
/// it. Wide enough for a short query; a field too narrow for the long hint
/// shows a short one instead.
const SEARCH_FIELD_MIN_W: f32 = 180.0;

impl App {
    /// Resolve dragged track ids to their source files for the native
    /// drag-out. The visible rows cover the common case; anything not in view
    /// (e.g. a search-box hit dragged from another view) falls back to a
    /// catalog lookup. Ids that resolve nowhere are skipped.
    fn native_paths_for(&self, ids: &[Id]) -> Vec<PathBuf> {
        let cat = Catalog::open(&self.db_path).ok();
        ids.iter()
            .filter_map(|&id| {
                if let Some(r) = self.rows.iter().find(|r| r.id == id) {
                    return Some(r.source_path.clone());
                }
                cat.as_ref()?.get_track(id).ok().map(|t| PathBuf::from(t.source_path))
            })
            .collect()
    }

    pub(crate) fn new(
        db_path: PathBuf,
        egui_ctx: egui::Context,
        render_state: Option<eframe::egui_wgpu::RenderState>,
    ) -> Self {
        // Install the Inter font stack and push the design tokens into egui's
        // global style before any text is laid out, so every stock widget already
        // matches the Ordnung visual language (see `ui::theme`). DejaVu Sans stays
        // in the fallback chain for the wide-Unicode glyphs Inter lacks.
        crate::ui::theme::install(&egui_ctx);
        util::mark("theme + fonts installed");
        let tex_graveyard = TexGraveyard::default();
        crate::ui::glass::install(&egui_ctx, render_state);
        util::mark("glass installed");
        // Dig cover downloads: many small CDN fetches, each answering on this
        // one channel (the dig is a single path, so there's no per-request
        // routing to do).
        let (dig_cover_tx, dig_cover_rx) = mpsc::channel();
        let (dig_prime_tx, dig_prime_rx) = mpsc::channel();
        let (dig_ids_tx, dig_ids_rx) = mpsc::channel();
        let (detail_warm_tx, detail_warm_rx) = mpsc::channel::<(String, u64)>();
        {
            let db = db_path.clone();
            thread::spawn(move || {
                for (token, release_id) in detail_warm_rx {
                    let _ = util::release_detail(&db, &token, release_id, true);
                }
            });
        }
        crate::browse_page::spawn_run_cache(db_path.clone());
        let bandcamp_status = Catalog::open(&db_path)
            .and_then(|c| c.bandcamp_statuses())
            .unwrap_or_default();
        let (browse_tx, browse_rx) = mpsc::channel();
        // Clone the context before it's moved into the audio engine below, so we
        // can hand it to the startup background refresh once the app is built.
        let startup_ctx = egui_ctx.clone();
        let (cover_tx, cover_rx) = mpsc::channel();
        let (art_save_tx, art_save_rx) = mpsc::channel();
        let (preview_tx, preview_rx) = mpsc::channel();
        let (link_tx, link_rx) = mpsc::channel();
        // Persistent thumbnail loader: one long-lived catalog connection serves
        // every visible-row cover, so we never pay a fresh `Catalog::open` per
        // thumbnail and the disk read + PNG decode stay off the UI thread.
        let (thumb_req_tx, thumb_req_rx) = mpsc::channel::<Id>();
        let (thumb_tx, thumb_rx) = mpsc::channel();
        let thumb_tx_usb = thumb_tx.clone();
        let (vinyl_tail_tx, vinyl_tail_rx) = mpsc::channel();
        spawn_thumb_loader(db_path.clone(), egui_ctx.clone(), thumb_req_rx, thumb_tx);
        // USB rows can't go through that loader (it reads the catalog, which
        // device tracks aren't in), but they need the same off-thread treatment:
        // their art lives on the stick, where a read costs milliseconds. Shares
        // the `thumb_tx` sink so finished decodes land in `poll_thumbs` with the
        // catalog path's.
        let (usb_thumb_req_tx, usb_thumb_req_rx) = mpsc::channel::<UsbThumbReq>();
        spawn_usb_thumb_loader(egui_ctx.clone(), usb_thumb_req_rx, thumb_tx_usb);
        // A second long-lived loader for vinyl cover art (collection + wantlist),
        // keyed by list and that list's row id. A small pool, so a cold cover
        // wall is decoded inside its reveal hold rather than trickling in.
        let (vinyl_cover_req_tx, vinyl_cover_req_rx) = mpsc::channel::<VinylCoverKey>();
        let (vinyl_cover_tx, vinyl_cover_rx) = mpsc::channel();
        spawn_vinyl_cover_loader(
            db_path.clone(),
            egui_ctx.clone(),
            vinyl_cover_req_rx,
            vinyl_cover_tx,
            VINYL_COVER_WORKERS,
        );
        // A third loader serving the search popup's vinyl rows. Its own channel
        // (and cache) because the popup shows records from outside the Vinyl
        // view, whose cache is pruned to that view's lists on every reload.
        let (search_cover_req_tx, search_cover_req_rx) = mpsc::channel::<VinylCoverKey>();
        let (search_cover_tx, search_cover_rx) = mpsc::channel();
        let (record_tx, record_rx) = mpsc::channel();
        spawn_vinyl_cover_loader(
            db_path.clone(),
            egui_ctx.clone(),
            search_cover_req_rx,
            search_cover_tx,
            1,
        );
        // Resolves the now-playing cover to a temp file off-thread (see
        // `now_playing_cover_url`) so the OS Now Playing panel can show artwork
        // without blocking the UI on a catalog read when a track starts.
        let (media_cover_tx, media_cover_rx) = mpsc::channel::<(Id, Option<String>)>();
        let (hires_tx, hires_rx) = mpsc::channel::<(Id, Vec<u8>)>();
        util::mark("loaders spawned");
        let mut app = App {
            catalog_probe: None,
            db_path,
            row_sources: crate::table::RowSources::default(),
            vinyl_loaded: false,
            rows: Vec::new(),
            filter: String::new(),
            search_hits: Vec::new(),
            search_query: String::new(),
            search_apply_at: None,
            search_popup_open: false,
            search_row_shown_at: None,
            focus_search: false,
            focus_table_filter: false,
            search_cursor: None,
            search_vinyl_covers: HashMap::new(),
            search_cover_req_tx,
            search_cover_rx,
            record_search: RecordSearch::Idle,
            record_generation: 0,
            record_cache: HashMap::new(),
            record_tx,
            record_rx,
            record_apply_at: None,
            selected: None,
            selection: HashSet::new(),
            select_anchor: None,
            selected_track: None,
            selected_has_external_art: false,
            convert_modal: None,
            batch_convert: None,
            job_rx: None,
            status: String::new(),
            status_last: String::new(),
            status_shown_at: 0.0,
            status_failed: String::new(),
            progress: None,
            load_error: None,
            cover_cache: HashMap::new(),
            thumb_req_tx,
            usb_thumb_req_tx,
            usb_generation: 0,
            thumb_rx,
            cover_full_cache: HashMap::new(),
            cover_inflight: HashSet::new(),
            cover_tx,
            cover_rx,
            vinyl: Vec::new(),
            wantlist: Vec::new(),
            vinyl_count: 0,
            vinyl_tab: VinylTab::Shelf(VinylList::Collection),
            sellers: Vec::new(),
            seller_current: None,
            seller_listings: Vec::new(),
            seller_listings_for: None,
            tracklist_open: false,
            tracklist_filter: String::new(),
            liked: Vec::new(),
            liked_keys: HashSet::new(),
            library_index: LibraryIndex::default(),
            library_index_dirty: true,
            library_index_rx: None,
            liked_to_get_only: false,
            tracklist_unsettled_only: false,
            crate_sets: Vec::new(),
            song_tags: HashMap::new(),
            crate_songs: Vec::new(),
            crate_songs_for: None,
            crate_layouts: HashMap::new(),
            tracklists: Vec::new(),
            tracklist_current: None,
            tracklist_entries: Vec::new(),
            tracklist_entries_for: None,
            tracklist_paste_open: false,
            tracklist_focus_paste: false,
            tracklist_paste: String::new(),
            tracklist_name: String::new(),
            tracklist_focus_name: false,
            tracklist_editing: None,
            tracklist_pick: None,
            seller_genres: HashMap::new(),
            seller_listings_rx: None,
            seller_hay: Vec::new(),
            seller_add: String::new(),
            seller_add_genres: Vec::new(),
            seller_all: false,
            seller_listing_shops: Vec::new(),
            seller_shop_counts: HashMap::new(),
            seller_mark_rows: None,
            seller_highlight: None,
            seller_scroll_to: false,
            viewed_releases: HashSet::new(),
            dug: Vec::new(),
            dug_genres: HashMap::new(),
            graph: graph::GraphState::default(),
            radio: radio::Radio::default(),
            graph_rect: egui::Rect::NOTHING,
            dig_graph: graph::GraphState::dig(),
            dig_graph_rect: egui::Rect::NOTHING,
            dig_window_open: false,
            seller_shipping: HashMap::new(),
            wantlist_watch: Vec::new(),
            seller_meta_rx: None,
            show_watch: false,
            watch_by_seller: true,
            browse_panel: None,
            browse_kept: Vec::new(),
            run_slide: Default::default(),
            sheet_slide: Default::default(),
            browse_open: Vec::new(),
            browse_serial: 0,
            browse_front: 0,
            search_expanded: false,
            browse_tx,
            browse_rx,
            vinyl_filter: String::new(),
            vinyl_flt: VinylFilters::default(),
            vinyl_genre_fallback: HashMap::new(),
            vinyl_genre_fallback_for: Vec::new(),
            genredb_info: None,
            vinyl_covers: HashMap::new(),
            vinyl_reveal_hold: None,
            vinyl_cover_req_tx,
            vinyl_cover_rx,
            vinyl_links: HashMap::new(),
            track_releases: HashMap::new(),
            vinyl_owned: HashSet::new(),
            vinyl_wanted: HashSet::new(),
            vinyl_owned_keys: HashSet::new(),
            vinyl_wanted_keys: HashSet::new(),
            vinyl_owned_tracks: HashSet::new(),
            vinyl_wanted_tracks: HashSet::new(),
            vinyl_confirmed: crate::jobs::Ledger::default(),
            vinyl_edit_rx: None,
            vinyl_edit_in_flight: None,
            vinyl_edit_queue: VecDeque::new(),
            vinyl_tail_tx,
            vinyl_tail_rx,
            confirm_vinyl_edit: None,
            collect_wanted: None,
            vinyl_sheet: None,
            vinyl_cursor: HashMap::new(),
            vinyl_cursor_moved: false,
            sheet_follows_dig: false,
            video_mid_start: None,
            sheet_rx: None,
            sheet_price_rx: None,
            sheet_bandcamp_rx: None,
            bandcamp_status,
            bandcamp_check_rx: None,
            bandcamp_coverage: (0, 0),
            versions: None,
            versions_rx: None,
            egui_ctx: egui_ctx.clone(),
            dig: None,
            dig_seed: 0x853C_49E6_748F_EA9B,
            dig_rx: None,
            detail_warmed: HashSet::new(),
            detail_warm_tx,
            dig_prime_tx,
            dig_prime_rx,
            dig_ids_tx,
            dig_ids_rx,
            dig_covers: HashMap::new(),
            dig_cover_order: VecDeque::new(),
            dig_cover_tx,
            dig_cover_rx,
            dig_start_keys: HashMap::new(),
            scroll_to_track: None,
            table_scroll: HashMap::new(),
            table_scroll_view: None,
            row_screen_rects: Vec::new(),
            table_screen_rect: None,
            playlist_screen_rects: Vec::new(),
            playlist_selection: Default::default(),
            nav_screen_rect: None,
            cover_drop: None,
            tags_editing: false,
            job_cancel: None,
            analysis: None,
            artwork_queue: VecDeque::new(),
            artwork_enrich: false,
            wantlist_after_fetch: Vec::new(),
            wantlist_after_fetch_label: String::new(),
            pending_wantlist_releases: Vec::new(),
            artwork_overwrite: false,
            artwork_set_cover: true,
            artwork_apply_album: true,
            artwork_album_overwrite: false,
            artwork_album_count: None,
            artwork_album_siblings: None,
            artwork_selected: 0,
            artwork_previews: None,
            artwork_saving: false,
            artwork_link: String::new(),
            artwork_link_busy: false,
            link_tx,
            link_rx,
            art_save_tx,
            art_save_rx,
            preview_tx,
            preview_rx,
            preview_cache: HashMap::new(),
            preview_inflight: HashSet::new(),
            config: Config::default(),
            column_order: TableColumn::DEFAULT_ORDER.to_vec(),
            hidden_columns: HashSet::new(),
            column_widths: HashMap::new(),
            column_widths_dirty: false,
            reset_column_widths: false,
            column_menu: None,
            col_filters: HashMap::new(),
            col_filter_open: None,
            tex_graveyard,
            inspector_open: false,
            inspector_applied: true,
            menu_installed: false,
            tour: None,
            settings_open: false,
            settings_tab: SettingsTab::default(),
            token_input: String::new(),
            discogs_auth: DiscogsAuth::default(),
            discogs_auth_rx: None,
            confirm_clear_db: false,
            confirm_clear_dug: false,
            look_editor: None,
            #[cfg(feature = "usb-export")]
            export_confirm: None,
            #[cfg(feature = "usb-export")]
            usb_setup_confirm: None,
            failure_report_title: String::new(),
            failure_report: Vec::new(),
            show_failure_report: false,
            hidden_format_notice: None,
            audio: None,
            audio_pending: true,
            entered_at: None,
            media_cover_tx,
            media_cover_rx,
            hires_tx,
            hires_rx,
            tag_edit: TagEdit::default(),
            tag_edit_saved: TagEdit::default(),
            edited_count: 0,
            missing_count: 0,
            recent_count: 0,
            missing_labels: Vec::new(),
            missing_rx: None,
            confirm_bulk_write: false,
            confirm_delete: None,
            confirm_usb_delete: None,
            confirm_usb_playlist_delete: None,
            confirm_usb_convert: None,
            #[cfg(feature = "usb-export")]
            confirm_usb_update: None,
            write_edits_running: false,
            export_running_to: None,
            auto_write_stalled_at: None,
            auto_write_job: false,
            auto_write_pending_latch: false,
            playlists: Vec::new(),
            playlist_stats: HashMap::new(),
            dup_groups: Vec::new(),
            dup_dirty: false,
            wave_save_pending: false,
            dup_loading: false,
            dup_rx: None,
            dup_decisions: HashMap::new(),
            dup_pending_bulk: None,
            dup_confirm_pos: None,
            missing_list: Vec::new(),
            health_tab: LibraryView::Duplicates,
            missing_pending_remove: None,
            usb_volumes: crate::detect_usb_volumes(),
            usb_last_poll: 0.0,
            usb_tracks: Vec::new(),
            usb_pdb_info: HashMap::new(),
            usb_loaded_for: None,
            usb_tree_edited: false,
            usb_playlists: Vec::new(),
            usb_playlist_tracks: HashMap::new(),
            vinyl_syncing: false,
            usb_loading: false,
            usb_rx: None,
            usb_eject_rx: None,
            usb_analysis: HashMap::new(),
            usb_analysis_rx: None,
            usb_analysis_progress: (0, 0),
            usb_analysis_cancel: None,
            nav: crate::ui::nav::NavState::new(NavDensity::WIDTHS, NavDensity::Narrow as usize),
            inspector_nav: crate::ui::nav::NavState::new(
                crate::inspector::InspectorDensity::WIDTHS,
                crate::inspector::InspectorDensity::Expanded as usize,
            ),
            view: LibraryView::Library,
            history_back: Vec::new(),
            history_fwd: Vec::new(),
            history_at: crate::views::Place {
                view: LibraryView::Library,
                tab: VinylTab::Shelf(VinylList::Collection),
                sheet: None,
            },
            history_replace: 0,
            renaming: None,
            sort: None,
            now_playing: None,
            native_drag_paths: Vec::new(),
            native_drag_release: None,
            pending_pick: None,
            scrub: None,
            wave_grab: None,
            volume_dirty: false,
            wave_zoom_secs: crate::player::DEFAULT_ZOOM_SECS,
            wave_zoom_notch: 0.0,
            wave_lane_h: crate::player::DEFAULT_LANE_H,
            grid_edit_open: false,
            grid_nudge_held: false,
            loop_beats: crate::cues::DEFAULT_LOOP_BEATS,
            cue_rename: None,
            update_rx: None,
            update_available: None,
            relaunch_bundle: None,
            tools_rx: None,
            ffmpeg_state: FfmpegState::Unknown,
        };
        let config = Config::load();
        util::mark("config loaded");
        app.token_input = config.discogs_token.clone();
        app.config = config;
        // The Market tab reopens on the shop looked at last.
        app.seller_current = Some(app.config.seller_current.clone()).filter(|s| !s.is_empty());
        app.vinyl_flt = app.config.vinyl_filters.clone();
        app.config.apply_appearance(&egui_ctx);
        // The video player's level. It has no panel yet — that's built on the
        // first video — but the level is recorded now so the first one to play
        // comes in at the saved volume rather than at full.
        webview::set_volume(app.config.volume);
        // A token on disk isn't proof it still works, so start at "unverified"
        // and let the Discogs tab verify on open rather than checking every
        // launch — that would spend a rate-limited request nobody asked for.
        if !app.discogs_token().trim().is_empty() {
            app.discogs_auth = DiscogsAuth::Unverified;
        }
        // Open on whichever section the user set as their home. A vinyl-first
        // collector lands on the shelf instead of the digital catalog.
        app.view = match app.config.startup_view {
            StartupView::Library => LibraryView::Library,
            StartupView::Vinyl => LibraryView::Vinyl,
            StartupView::Recent => LibraryView::RecentlyAdded,
        };
        // The home view is where the history starts, not a step from Library.
        app.history_at = app.here();
        // Restore the sidebar to the width tier it was left at.
        app.nav.tier = app.config.nav_density as usize;
        app.inspector_nav.tier = app.config.inspector_density as usize;
        // And the inspector drawer to the open/closed state it was left in.
        app.inspector_open = app.config.inspector_open;
        app.load_column_layout();
        // Seed the initial sort from the user's saved default (e.g. "Added,
        // newest first") before the first load so it's applied on launch.
        app.sort = app.default_sort();
        app.reload();
        util::mark("first reload done");
        app.recount_missing();
        // Refresh anything we always want current (Discogs vinyl collection)
        // in the background as soon as the catalog is loaded.
        app.spawn_startup_refresh(startup_ctx.clone());
        // Make sure the converter is there (first launch, or a build that
        // pins a newer ffmpeg): a quiet background download, see `jobs.rs`.
        app.ensure_ffmpeg(startup_ctx.clone());
        // Ask GitHub once, off-thread, whether a newer release is out. The result
        // drives a dismissible banner; a network failure is swallowed (no banner).
        app.spawn_update_check(startup_ctx);
        // Last, so the tour draws over a fully built window rather than an
        // empty one: a new user should see what they're being told about.
        app.maybe_open_tour();
        util::mark("app built (background: missing stat, sync, ffmpeg, update check)");
        app
    }

    /// Fire the one-shot "is there a newer release?" check on a background
    /// thread, handing the result back through `update_rx`. Best-effort: any
    /// transport error resolves to `None`, so a flaky network never nags. The
    /// running version is the GUI crate's compile-time `CARGO_PKG_VERSION`, which
    /// inherits the workspace version stamped into each release build.
    pub(crate) fn spawn_update_check(&mut self, ctx: egui::Context) {
        self.update_rx = Some(util::spawn_oneshot(&ctx, move || {
            let current = env!("CARGO_PKG_VERSION");
            ordnung_core::update::check_latest(current).ok().flatten()
        }));
    }

    /// Persist the settings, reporting a failure in the status line. True
    /// when they were saved.
    pub(crate) fn save_config(&mut self) -> bool {
        match self.config.save() {
            Ok(()) => true,
            Err(e) => {
                self.status = format!("Couldn't save settings: {e}");
                false
            }
        }
    }

    /// The Discogs token to use: the saved config value wins; if unset, fall
    /// back to the `DISCOGS_TOKEN` environment variable (so existing setups keep
    /// working). Returns an empty string when neither is set.
    pub(crate) fn discogs_token(&self) -> String {
        let saved = self.config.discogs_token.trim();
        if !saved.is_empty() {
            saved.to_string()
        } else {
            std::env::var("DISCOGS_TOKEN").unwrap_or_default()
        }
    }

    /// Verify the saved token against `GET /oauth/identity` on a worker thread.
    /// This is the whole point of the Discogs tab: it answers "am I actually
    /// signed in?" up front instead of letting a bad token surface as a failed
    /// artwork fetch hours later. A confirmed username is persisted to config,
    /// which also saves the separate lookup the vinyl collection used to need.
    pub(crate) fn spawn_discogs_identity_check(&mut self, ctx: egui::Context) {
        let token = self.discogs_token().trim().to_string();
        if token.is_empty() {
            self.discogs_auth = DiscogsAuth::SignedOut;
            self.discogs_auth_rx = None;
            return;
        }
        self.discogs_auth = DiscogsAuth::Checking;
        self.discogs_auth_rx = Some(util::spawn_oneshot(&ctx, move || {
            let client = discogs::Client::new(token);
            match client.identity() {
                Ok(username) => DiscogsAuth::Connected { username },
                // "Token is bad" and "network is down" need very different
                // wording in the UI, so tell them apart by status.
                Err(ordnung_core::error::Error::Discogs {
                    status: 401 | 403, ..
                }) => DiscogsAuth::Rejected,
                Err(e) => DiscogsAuth::Unreachable {
                    detail: e.to_string(),
                },
            }
        }));
    }

    /// Drain the identity check's result. Persists a confirmed username so the
    /// collection views can address the user's Discogs account across launches.
    pub(crate) fn poll_discogs_identity(&mut self) {
        let Some(rx) = &self.discogs_auth_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(auth) => {
                if let DiscogsAuth::Connected { username } = &auth {
                    if &self.config.discogs_username != username {
                        self.config.discogs_username = username.clone();
                        let _ = self.config.save();
                    }
                }
                self.discogs_auth = auth;
                self.discogs_auth_rx = None;
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                // Worker died without sending; don't strand the UI on a spinner.
                self.discogs_auth = DiscogsAuth::Unreachable {
                    detail: "the check didn't finish".into(),
                };
                self.discogs_auth_rx = None;
            }
        }
    }

    /// Tiny floating info glyph over the top-right corner of an open playlist's
    /// table, tucked just left of the inspector's pull tab. Clicking it opens a
    /// small popup with the playlist's rollup totals: how many files it holds,
    /// their combined size and their combined running time (from
    /// `playlist_stats`, refreshed on every reload); clicking anywhere else
    /// closes it. Painted as an overlay `Area` so the table keeps its full width.
    fn draw_playlist_info_glyph(&self, ui: &egui::Ui, pid: Id) {
        /// Glyph diameter.
        const D: f32 = 16.0;
        let stats = self.playlist_stats.get(&pid).copied().unwrap_or_default();
        let content = ui.max_rect();
        let pos = egui::pos2(content.right() - INSPECTOR_TAB_W - 8.0 - D, content.top() + 6.0);
        egui::Area::new(egui::Id::new("playlist_info_glyph"))
            .order(egui::Order::Middle)
            .fixed_pos(pos)
            .show(ui.ctx(), |ui| {
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(D, D), egui::Sense::click());
                let popup_id = egui::Id::new("playlist_info_popup");
                if resp.clicked() {
                    ui.memory_mut(|m| m.toggle_popup(popup_id));
                }
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                // Quiet until pointed at (or open), like the inspector tab: the
                // glyph is a persistent affordance over the table, not a call to
                // action.
                let open = ui.memory(|m| m.is_popup_open(popup_id));
                let color = if resp.hovered() || open {
                    crate::ui::tokens::color::LABEL
                } else {
                    crate::ui::tokens::color::LABEL_3
                };
                ui.painter().circle_stroke(
                    rect.center(),
                    D / 2.0 - 1.0,
                    egui::Stroke::new(1.0, color),
                );
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "i",
                    egui::FontId::proportional(10.0),
                    color,
                );
                let files = if stats.tracks == 1 { "file" } else { "files" };
                egui::popup::popup_below_widget(
                    ui,
                    popup_id,
                    &resp,
                    egui::PopupCloseBehavior::CloseOnClickOutside,
                    |ui| {
                        ui.set_min_width(110.0);
                        ui.label(crate::ui::hover::note(format!(
                            "{} {files}\n{}\n{}",
                            stats.tracks,
                            fmt_bytes(stats.bytes),
                            fmt_running_time(stats.duration_ms),
                        )));
                    },
                );
            });
    }

    /// Is this record on the collection shelf? Matches the pressing first and
    /// then the record: `release_id` against the cached ids, else the
    /// artist/title work key against every owned row. The second leg is what
    /// keeps a label run honest when Discogs lists the test pressing of a
    /// record you own the standard 12" of.
    pub(crate) fn owns_record(&self, release_id: u64, artist: &str, title: &str) -> bool {
        self.vinyl_owned.contains(&release_id)
            || self
                .vinyl_owned_keys
                .contains(&crate::dig::work_key(artist, title))
    }

    /// The wantlist twin of [`App::owns_record`].
    pub(crate) fn wants_record(&self, release_id: u64, artist: &str, title: &str) -> bool {
        self.vinyl_wanted.contains(&release_id)
            || self
                .vinyl_wanted_keys
                .contains(&crate::dig::work_key(artist, title))
    }

    /// Refresh after a write that only changed which tracks a playlist holds.
    /// The sidebar's tree and stats are re-read, and the rows when a
    /// playlist is the view; the catalog-wide row sources are kept. A full
    /// [`Self::reload`] sees "the catalog changed" and re-reads every track's
    /// analysis — every waveform envelope in the library, tens of megabytes —
    /// which is the hitch a drop onto a playlist used to land with. Nothing
    /// about the tracks themselves moved, so none of that is stale.
    ///
    /// The caller has to have proved the playlist write is the only change
    /// since the last reload (see `SidebarAction::AddTracks`): the probe is
    /// consumed here so `reload` doesn't take the write for a track change.
    pub(crate) fn reload_after_playlist_edit(&mut self) {
        if let Some(p) = self.catalog_probe.as_mut() {
            let _ = p.changed();
        }
        // The held playlist listing is what the write changed.
        self.row_sources.forget_playlist();
        (self.playlists, self.playlist_stats) = Catalog::open(&self.db_path)
            .and_then(|c| Ok((c.list_playlists()?, c.playlist_stats()?)))
            .unwrap_or_default();
        if matches!(self.view, LibraryView::Playlist(_)) {
            self.reload();
        }
    }

    pub(crate) fn reload(&mut self) {
        let began = Instant::now();
        // One question first: has anything written the catalog since the last
        // reload? A view switch or a search keystroke hasn't, and then every
        // catalog-wide refresh below (playlist stats, the analysis blobs, the
        // vinyl cross-references) would only re-read what's already held.
        // Unchanged means only the view's own rows are queried. The probe
        // answers "changed" on its first call and on any failure, so nothing
        // is ever skipped without proof.
        if self.catalog_probe.is_none() {
            // Lazily, and retried: on a first launch the file doesn't exist
            // until the `Catalog::open` below creates it.
            self.catalog_probe = ordnung_core::catalog::ChangeProbe::open(&self.db_path).ok();
        }
        let changed = self.catalog_probe.as_mut().map_or(true, |p| p.changed());
        if changed {
            util::mark_early("reload: probe says changed");
            // Whatever view is showing, every cache built from the catalog is
            // now stale; each refills on its next use.
            self.row_sources.invalidate();
            self.vinyl_loaded = false;
            // The library by song, for every view that marks which songs
            // are files here: a pass over the tracks, so it rebuilds off
            // the UI thread and lands when a view next asks.
            self.rebuild_library_index();
            // Rows are about to be rebuilt from the catalog, so any waveform
            // bytes a (re)analysis rewrote are now stale in the smoothing cache
            // — and its key can't see a change that kept the envelope's length.
            // Reload is the one choke point every catalog write funnels
            // through, so drop it here.
            crate::player::clear_smooth_cache();
            // Refresh the sidebar's playlist tree. If the viewed playlist was
            // deleted (or turned out to be a folder), fall back to the Library
            // below so the table never queries a playlist that no longer exists.
            (self.playlists, self.playlist_stats) = Catalog::open(&self.db_path)
                .and_then(|c| {
                    util::mark_early("reload: catalog opened");
                    let p = c.list_playlists()?;
                    util::mark_early("reload: playlists listed");
                    Ok((p, c.playlist_stats()?))
                })
                .unwrap_or_default();
            util::mark_early("reload: playlist stats");
        }
        if let LibraryView::Playlist(id) = self.view {
            let still_valid = self.playlists.iter().any(|p| p.id == id && !p.is_folder);
            if !still_valid {
                self.view = LibraryView::Library;
            }
        }
        // USB views build rows from the scanned device (no catalog involved);
        // everything else queries the catalog. Both feed the same
        // post-processing below so filters/selection/covers behave uniformly.
        let loaded = if matches!(self.view, LibraryView::Usb(..)) {
            // The rows carry the songs' tags (see `usb_rows`), so the tag
            // map is read before them, not only after as below.
            if changed {
                self.load_crate_sets();
            }
            Ok(self.usb_rows())
        } else {
            // A tag's rows are the library tracks its songs resolve to,
            // through the one index (`library_index`) every song view asks.
            if matches!(self.view, LibraryView::CrateSet(_)) {
                self.ensure_library_index();
            }
            load_rows(
                &self.db_path,
                &self.filter,
                &self.view,
                &mut self.row_sources,
                &self.egui_ctx,
                &self.library_index,
            )
        };
        if changed {
            util::mark_early("reload: rows loaded");
        }
        match loaded {
            Ok(rows) => {
                // Narrow to the rows passing every active per-column filter before
                // computing the live set, so the selection/cover bookkeeping below
                // only ever references rows the user can actually see.
                let rows = self.apply_col_filters(rows);
                // Evict cover textures for tracks that are no longer in the
                // visible set; keep the ones still present (the texture id is
                // stable since track ids don't change). Safe mid-frame: `Tex`
                // defers the actual GPU frees to the next frame (see `tex.rs`).
                let live: std::collections::BTreeSet<Id> = rows.iter().map(|r| r.id).collect();
                // The inspector keeps describing the primary row across a
                // view switch (a playlist without it, the vinyl wall, the
                // health tabs, all of which load no rows for it), so its
                // covers stay cached with it. Evicting them here re-decoded
                // and re-uploaded the same image on the very next frame, and
                // the panel flickered through a spinner on every switch.
                let primary = self.selected;
                // A plain view switch (no catalog write) keeps every catalog
                // thumbnail: evicting the ones the new view doesn't show
                // meant re-decoding them on the way back, and the covers
                // popped in a frame or two after the rows — the list read as
                // rebuilt on every click. They're trimmed to the live set
                // only when the catalog changed (every in-app cover edit
                // also drops its own entry, so kept textures never go
                // stale). USB rows keep the per-view rule: their ids are
                // reused across sticks.
                let keep = |id: &Id| {
                    live.contains(id)
                        || primary == Some(*id)
                        || (!changed && usb_track_index(*id).is_none())
                };
                self.cover_cache.retain(|id, _| keep(id));
                self.cover_full_cache.retain(|id, _| keep(id));
                self.cover_inflight.retain(|id| keep(id));
                // Drop any selected/anchor ids that filtered out of the view so a
                // drag-out never references a row the user can't see.
                self.selection.retain(|id| live.contains(id));
                if self.select_anchor.is_some_and(|id| !live.contains(&id)) {
                    self.select_anchor = None;
                }
                self.rows = rows;
                for (i, r) in self.rows.iter_mut().enumerate() {
                    r.natural = i;
                }
                self.apply_sort();
                self.load_error = None;
            }
            Err(e) => {
                self.rows.clear();
                self.cover_cache.clear();
                self.cover_full_cache.clear();
                self.cover_inflight.clear();
                self.selection.clear();
                self.select_anchor = None;
                self.load_error = Some(e);
            }
        }
        // Refresh the count of tracks pending a source-file write (drives the
        // bulk-write button). Independent of the visible filter — it reflects the
        // whole catalog. A failure here just leaves the button hidden.
        if changed {
            self.edited_count = Catalog::open(&self.db_path)
                .and_then(|c| c.count_edited())
                .unwrap_or(0);
        }

        // The "recently added" count drives the sidebar badge: how many tracks
        // were added in the last day. It's a cheap count (no Track building) and
        // view-independent, so refresh it on every reload. A failure just hides
        // the badge.
        if changed {
            self.recent_count = Catalog::open(&self.db_path)
                .and_then(|c| c.count_recently_added())
                .unwrap_or(0);
        }

        // The duplicate finder is a full-catalog scan (the acoustic pass decodes and
        // slides every fingerprint against its duration neighbours), so it must not
        // run synchronously here — `reload` is on the UI thread and called for
        // unrelated refreshes. Just flag the cache stale; `poll_duplicates` (which
        // has the egui `Context`) runs the scan off-thread. Clear it when the view
        // isn't showing to free the held Tracks.
        if self.view == LibraryView::Duplicates {
            self.dup_dirty = true;
        } else if !self.dup_groups.is_empty() {
            self.dup_groups = Vec::new();
        }

        // Likewise, only stat the catalog for the Missing view while it's showing;
        // keep the toolbar/sidebar count in sync with what the view displays.
        if self.view == LibraryView::Missing {
            self.missing_list = Catalog::open(&self.db_path)
                .and_then(|c| c.missing_tracks())
                .unwrap_or_default();
            self.missing_count = self.missing_list.len() as u64;
            // Keep the relocate-button hover list in step with the view (e.g. as
            // rows are removed) without a second catalog round-trip.
            self.missing_labels = self
                .missing_list
                .iter()
                .map(|t| {
                    let artist = t.tags.artist.as_deref().unwrap_or("").trim();
                    let title = t.tags.title.as_deref().unwrap_or("").trim();
                    match (artist.is_empty(), title.is_empty()) {
                        (false, false) => format!("{artist} — {title}"),
                        (true, false) => title.to_string(),
                        (false, true) => artist.to_string(),
                        (true, true) => Path::new(&t.source_path)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| t.source_path.clone()),
                    }
                })
                .collect();
        } else if !self.missing_list.is_empty() {
            self.missing_list = Vec::new();
        }

        // The rest of this bookkeeping is catalog-wide, so it only moves when
        // the catalog does.
        if changed {
            util::mark_early("reload: rows sorted, counts");
            // Both shelves, read once: the badge count, the by-release and
            // by-song sets the menus check, the by-track sets and the Vinyl
            // section's lists and link map below all come from this one pair
            // of reads instead of each querying the tables again.
            (self.vinyl, self.wantlist) = Catalog::open(&self.db_path)
                .and_then(|c| {
                    Ok((
                        c.list_vinyl(VinylList::Collection)?,
                        c.list_vinyl(VinylList::Wantlist)?,
                    ))
                })
                .unwrap_or_default();
            self.vinyl_count = self.vinyl.len() as u64;
            // track → Discogs release, so the library's right-click menu knows which
            // tracks have a release worth wantlisting. Loaded in every view (unlike
            // the grid's reverse map below) because that menu is the library's.
            self.track_releases = Catalog::open(&self.db_path)
                .and_then(|c| c.release_track_links())
                .map(|pairs| pairs.into_iter().map(|(rid, tid)| (tid, rid)).collect())
                .unwrap_or_default();
            // Which catalog tracks are a record on either shelf: the exact
            // Discogs release id first, album/artist metadata as the fallback
            // (see `Catalog::vinyl_catalog_links`; the fallback is the point,
            // since most tracks carry no release id). One pass over the
            // catalog for both lists; each list keeps the links to its own
            // releases, so a wanted record never reads as owned. Three views
            // of the same membership: by release (the grid's both-lists
            // check), by work key and by track (the library's menu).
            let records: Vec<VinylRecord> = self
                .vinyl
                .iter()
                .chain(self.wantlist.iter())
                .cloned()
                .collect();
            let links = Catalog::open(&self.db_path)
                .and_then(|c| c.vinyl_catalog_links(&records))
                .unwrap_or_default();
            for (rows, releases, keys, tracks) in [
                (
                    &self.vinyl,
                    &mut self.vinyl_owned,
                    &mut self.vinyl_owned_keys,
                    &mut self.vinyl_owned_tracks,
                ),
                (
                    &self.wantlist,
                    &mut self.vinyl_wanted,
                    &mut self.vinyl_wanted_keys,
                    &mut self.vinyl_wanted_tracks,
                ),
            ] {
                *releases = rows.iter().map(|r| r.release_id).collect();
                *keys = rows
                    .iter()
                    .map(|r| crate::dig::work_key(&r.artist, &r.title))
                    .collect();
                *tracks = links
                    .iter()
                    .filter(|(rid, _)| releases.contains(rid))
                    .map(|(_, tid)| *tid)
                    .collect();
            }
            // release_id → [track_id], the grid's "in catalog" badge.
            self.vinyl_links = HashMap::new();
            for (rid, tid) in links {
                self.vinyl_links.entry(rid).or_default().push(tid);
            }
            // The sidebar and the menus show these in every view, so they
            // refresh here rather than in the Vinyl-only block below (where
            // they used to live, and where a crate made elsewhere stayed
            // invisible until the Vinyl section was opened).
            // The crate of liked songs: one row per like, loads whole.
            self.load_liked();
            // The crates: a few rows each; the open one's songs load lazily.
            self.load_crate_sets();
            // Saved tracklists likewise: a few rows each; their lines load
            // lazily in the Tracklists window.
            self.tracklists = Catalog::open(&self.db_path)
                .and_then(|c| c.list_tracklists())
                .unwrap_or_default();
            if self
                .tracklist_current
                .is_some_and(|id| !self.tracklists.iter().any(|t| t.id == id))
            {
                self.tracklist_current = None;
            }
            util::mark_early("reload: vinyl refs, liked, crates, tracklists");
        }
        // The Vinyl section's lists load on the first visit and again whenever
        // the catalog changes; a plain switch back to the section reuses them.
        if self.view == LibraryView::Vinyl && (changed || !self.vinyl_loaded) {
            // The shelves themselves (and the link map) are held from the
            // catalog-wide block above.
            self.vinyl_loaded = true;
            self.dug = Catalog::open(&self.db_path)
                .and_then(|c| c.list_dug_releases())
                .unwrap_or_default();
            // Dug records carry no tags of their own; the detail cache (the
            // dig fetches every landed release's detail) and the bulk genre
            // database supply them for the map's genre clouds.
            let dug_ids: Vec<u64> = self.dug.iter().map(|d| d.release_id).collect();
            if !dug_ids.is_empty() && dug_ids.len() != self.dug_genres.len() {
                let mut map = Catalog::open(&self.db_path)
                    .and_then(|c| c.release_genres(&dug_ids))
                    .unwrap_or_default();
                let still: Vec<u64> = dug_ids
                    .iter()
                    .copied()
                    .filter(|id| !map.contains_key(id))
                    .collect();
                if !still.is_empty() {
                    if let Ok(Some(gdb)) =
                        genredb::GenreDb::open(&genredb::default_path(&self.db_path))
                    {
                        if let Ok(more) = gdb.genres_for(&still) {
                            map.extend(more);
                        }
                    }
                }
                // Every id gets an entry, so the length check above is a
                // stable "seen this set" test.
                for id in &dug_ids {
                    map.entry(*id).or_default();
                }
                self.dug_genres = map;
            }
            // Shelf rows synced before the genres column existed carry no tags
            // until the next Discogs refresh; in the meantime, fill in whatever
            // the release-detail cache already knows. Memoized on the missing
            // set: this branch runs on every search keystroke, and the lookup
            // parses a JSON detail per cached release.
            let mut missing: Vec<u64> = self
                .vinyl
                .iter()
                .chain(self.wantlist.iter())
                .filter(|r| r.genres.is_empty())
                .map(|r| r.release_id)
                .collect();
            missing.sort_unstable();
            missing.dedup();
            if !missing.is_empty() {
                if missing != self.vinyl_genre_fallback_for {
                    self.vinyl_genre_fallback = Catalog::open(&self.db_path)
                        .and_then(|c| c.release_genres(&missing))
                        .unwrap_or_default();
                    self.vinyl_genre_fallback_for = missing;
                }
                for r in self.vinyl.iter_mut().chain(self.wantlist.iter_mut()) {
                    if r.genres.is_empty() {
                        if let Some(tags) = self.vinyl_genre_fallback.get(&r.release_id) {
                            r.genres = tags.clone();
                        }
                    }
                }
                // Whatever is still untagged gets the bulk genre database, when
                // one has been imported. Keyed lookups only — cheap enough to
                // run un-memoized on every reload.
                let still: Vec<u64> = self
                    .vinyl
                    .iter()
                    .chain(self.wantlist.iter())
                    .filter(|r| r.genres.is_empty())
                    .map(|r| r.release_id)
                    .collect();
                if !still.is_empty() {
                    if let Ok(Some(gdb)) =
                        genredb::GenreDb::open(&genredb::default_path(&self.db_path))
                    {
                        if let Ok(map) = gdb.genres_for(&still) {
                            for r in self.vinyl.iter_mut().chain(self.wantlist.iter_mut()) {
                                if r.genres.is_empty() {
                                    if let Some(tags) = map.get(&r.release_id) {
                                        r.genres = tags.clone();
                                    }
                                }
                            }
                        }
                    }
                }
            }
            // What the genre menu says about the bulk database: its dump date
            // and row count, from its meta stamps (never a table scan).
            self.genredb_info = genredb::GenreDb::open(&genredb::default_path(&self.db_path))
                .ok()
                .flatten()
                .map(|db| (db.dump_date().unwrap_or_default(), db.kept()));
            // Saved sellers, their shipping floors and the wantlist watch.
            // The sellers are a handful of rows, but the count and the floor
            // behind each are aggregates over every cached listing (tens of
            // thousands of rows) and the watch is a join against them: ~20 ms
            // that held every Vinyl visit after a catalog change. They're
            // read off the UI thread and land in `poll_seller_meta`; until
            // then the section shows what it had. Their (potentially huge)
            // listing caches load lazily in the Sellers tab, not here.
            self.seller_meta_rx = Some(util::read_off_thread(
                &self.db_path,
                &self.egui_ctx,
                |c| Ok((c.list_sellers()?, c.seller_shipping_floor()?, c.wantlist_offers()?)),
            ));
            // The auditioned-releases set is one row per record actually
            // listened to, so it loads whole alongside.
            self.viewed_releases = Catalog::open(&self.db_path)
                .and_then(|c| c.viewed_releases())
                .map(|ids| ids.into_iter().collect())
                .unwrap_or_default();
            // Evict cover textures for records no longer present (`Tex` makes
            // the mid-frame eviction safe — see `tex.rs`).
            let live: HashSet<VinylCoverKey> = self
                .vinyl
                .iter()
                .map(|v| (VinylList::Collection, v.instance_id))
                .chain(
                    self.wantlist
                        .iter()
                        .map(|v| (VinylList::Wantlist, v.instance_id)),
                )
                .collect();
            self.vinyl_covers.retain(|key, _| live.contains(key));
        } else if self.view != LibraryView::Vinyl
            && (!self.seller_listings.is_empty() || self.seller_listings_rx.is_some())
        {
            // Leaving the section keeps the record lists and the cover
            // textures, so coming back is instant: the wall is painted from
            // cache on the first frame rather than re-decoded cover by cover.
            // The seller listings are dropped (the Sellers tab re-reads them
            // on the next visit).
            self.drop_seller_listings();
        }
        if changed && util::startup_done() {
            util::mark(&format!(
                "reload after a catalog change: {} rows, {:.0} ms",
                self.rows.len(),
                began.elapsed().as_secs_f64() * 1000.0
            ));
        }
    }

    /// Adopt a finished off-thread duplicate scan and start a fresh one when the
    /// cache is stale. The acoustic-fingerprint pass is a full-catalog scan, so it
    /// runs on a worker thread (which holds the egui `Context` to wake the UI when
    /// done) rather than blocking the frame the user clicks the tab. `dup_dirty`
    /// bursts from successive `reload`s coalesce: only one scan runs at a time, and
    /// a dirty flag set during a scan triggers exactly one rescan when it lands.
    fn poll_duplicates(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.dup_rx {
            if let Ok(groups) = rx.try_recv() {
                self.dup_groups = groups;
                self.dup_loading = false;
                self.dup_rx = None;
            }
        }
        if self.view != LibraryView::Duplicates || !self.dup_dirty || self.dup_loading {
            return;
        }
        self.dup_dirty = false;
        self.dup_loading = true;
        let db = self.db_path.clone();
        self.dup_rx = Some(util::spawn_oneshot(ctx, move || {
            Catalog::open(&db)
                .and_then(|c| c.find_duplicates())
                .unwrap_or_default()
        }));
    }

    /// Keep the sidebar's device list live and the USB view's track list
    /// loaded. Volumes are re-detected every couple of seconds (a cheap
    /// `/Volumes` readdir); the per-volume track scan walks the whole device
    /// reading tags, so it runs on a worker thread like the duplicate scan.
    /// Pulling the viewed stick falls the view back to the Library.
    fn poll_usb(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        if now - self.usb_last_poll >= 2.0 || self.usb_last_poll == 0.0 {
            self.usb_last_poll = now;
            self.usb_volumes = crate::detect_usb_volumes();
        }
        // Keep a frame scheduled ~2s out even when the app is idle, so a
        // plugged-in stick appears without the user having to wiggle the mouse
        // to force a frame. Re-armed unconditionally every frame (egui
        // coalesces these): if it were only re-armed when a poll runs, the
        // scheduled frame could land a hair before the 2s threshold, skip the
        // poll, and the wake-up chain would die until the next input event.
        ctx.request_repaint_after(std::time::Duration::from_secs(2));
        // Surface a finished eject's outcome, and re-detect right away so a
        // successful eject drops the volume from the sidebar this frame.
        if let Some(rx) = &self.usb_eject_rx {
            if let Ok(msg) = rx.try_recv() {
                self.status = msg;
                self.usb_eject_rx = None;
                self.usb_volumes = crate::detect_usb_volumes();
            }
        }
        // Adopt finished scans; results are tagged with their volume so a
        // stale scan (user already switched sticks) can't fill the wrong view.
        // A rekordbox stick sends two: the instant pdb-built view first (the
        // CDJ path), then the full file scan that replaces it — so the loop
        // drains everything pending and the channel closes only on `complete`.
        while let Some(rx) = &self.usb_rx {
            let Ok(scan) = rx.try_recv() else { break };
            self.usb_loading = false;
            if scan.complete {
                self.usb_rx = None;
            }
            if self.usb_loaded_for.as_deref() == Some(scan.vol.as_path()) {
                // Indices shift between the pdb view and the file scan (extra
                // files appear, missing ones drop), so carry the (index-coded)
                // selection across by path, and drop the synthetic-id texture
                // cache — the same index may now be a different track.
                let selected_path = self
                    .selected
                    .filter(|id| *id >= USB_ID_BASE)
                    .and_then(usb_track_index)
                    .and_then(|i| self.usb_tracks.get(i))
                    .map(|t| t.source_path.clone());
                self.usb_tracks = scan.tracks;
                self.usb_generation = self.usb_generation.wrapping_add(1);
                self.usb_playlists = scan.playlists;
                self.usb_playlist_tracks = scan.playlist_tracks;
                self.usb_pdb_info = scan.pdb_info;
                // A playlist edited while this scan ran (in the seconds
                // between the instant pdb view and the file scan) is on the
                // stick but not in the scan's tree: take the stick's as it
                // is now, or the edit vanishes from the sidebar until a rescan.
                if self.usb_tree_edited {
                    if let Ok(export) = ordnung_rbdb::pdb::read_stick(&scan.vol) {
                        self.apply_usb_export(&scan.vol, &export);
                    }
                }
                if let Some(p) = selected_path {
                    self.selected = self
                        .usb_tracks
                        .iter()
                        .position(|t| t.source_path == p)
                        .map(usb_track_id);
                    self.selection.clear();
                    if let Some(id) = self.selected {
                        self.selection.insert(id);
                    }
                    self.refresh_selected();
                }
                self.cover_cache.retain(|id, _| *id < USB_ID_BASE);
                // Build the table rows for whatever USB view is showing.
                self.reload();
                // The full file scan is the trigger for auto-analysis: only
                // now do we know which files' BPM/key neither the pdb nor
                // the tags could fill.
                if scan.complete {
                    self.spawn_usb_analysis(ctx);
                }
            }
        }
        // Adopt auto-analysis results as they stream in; each one can fill a
        // visible "—" cell, so the USB view reloads per batch. The channel
        // closing (workers done or cancelled) ends the run.
        if let Some(rx) = &self.usb_analysis_rx {
            let mut got_any = false;
            loop {
                match rx.try_recv() {
                    Ok(a) => {
                        self.usb_analysis.insert(a.path.clone(), a);
                        self.usb_analysis_progress.0 += 1;
                        got_any = true;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.usb_analysis_rx = None;
                        self.usb_analysis_cancel = None;
                        let (done, _) = self.usb_analysis_progress;
                        self.usb_analysis_progress = (0, 0);
                        if done > 0 {
                            self.status = format!("Analyzed {}.", util::count(done, "device track"));
                        }
                        break;
                    }
                }
            }
            if got_any {
                if self.usb_analysis_rx.is_some() {
                    let (done, total) = self.usb_analysis_progress;
                    self.status = format!("Analyzing device tracks… {done}/{total}");
                }
                if matches!(self.view, LibraryView::Usb(..)) {
                    self.reload();
                }
            }
        }
        // The scan cache lives as long as its volume stays mounted — hopping
        // between the Library and USB source tabs must not re-read the whole
        // stick each time (it used to: the cache was freed the moment the view
        // moved elsewhere, so every visit was a full rescan). It's dropped only
        // when the device is actually gone.
        if let Some(loaded) = self.usb_loaded_for.clone() {
            if !self.usb_volumes.iter().any(|v| v.path == loaded) {
                self.usb_tracks = Vec::new();
                self.usb_generation = self.usb_generation.wrapping_add(1);
                self.usb_playlists = Vec::new();
                self.usb_playlist_tracks = HashMap::new();
                self.usb_pdb_info = HashMap::new();
                self.usb_loaded_for = None;
                // The stick is gone: stop analyzing its files and drop the
                // results — they're keyed by paths that no longer exist.
                if let Some(c) = &self.usb_analysis_cancel {
                    c.store(true, Ordering::Relaxed);
                }
                self.usb_analysis = HashMap::new();
                self.usb_analysis_rx = None;
                self.usb_analysis_cancel = None;
                self.usb_analysis_progress = (0, 0);
            }
        }
        // Which volume should be scanned. The viewed device always wins; with
        // no USB view open, the first detected volume still gets scanned in
        // the background — plugging a stick in is what kicks off the scan and
        // its auto-analysis, not opening the view (which then finds the rows,
        // and any analyzed BPM/keys, already waiting).
        let vol = match &self.view {
            LibraryView::Usb(vol, _) => {
                let vol = vol.clone();
                if !self.usb_volumes.iter().any(|v| v.path == vol) {
                    self.view = LibraryView::Library;
                    self.reload();
                    return;
                }
                vol
            }
            // Only when nothing is loaded yet: with two sticks plugged, the
            // one already scanned must not be evicted by the other until the
            // user actually opens its view.
            _ if self.usb_loaded_for.is_none() => match self.usb_volumes.first() {
                Some(v) => v.path.clone(),
                None => return,
            },
            _ => return,
        };
        if self.usb_loading || self.usb_loaded_for.as_deref() == Some(vol.as_path()) {
            return;
        }
        self.usb_loaded_for = Some(vol.clone());
        self.usb_tracks = Vec::new();
        self.usb_playlists = Vec::new();
        self.usb_playlist_tracks = HashMap::new();
        self.usb_pdb_info = HashMap::new();
        // A different stick is loading: its files are different paths, so the
        // previous device's analysis results can't apply. Cancel and restart.
        if let Some(c) = &self.usb_analysis_cancel {
            c.store(true, Ordering::Relaxed);
        }
        self.usb_analysis = HashMap::new();
        self.usb_analysis_rx = None;
        self.usb_analysis_cancel = None;
        self.usb_analysis_progress = (0, 0);
        self.usb_loading = true;
        self.usb_tree_edited = false;
        let (tx, rx) = std::sync::mpsc::channel();
        self.usb_rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            // Stage 1, the CDJ path: rows straight out of export.pdb, in
            // milliseconds. Stage 2 is the real file scan, which replaces
            // them with tag-read rows (and finds files the pdb doesn't list).
            if let Some(quick) = read_usb_pdb(&vol) {
                let _ = tx.send(quick);
                ctx.request_repaint();
            }
            let _ = tx.send(scan_usb_volume(vol));
            ctx.request_repaint();
        });
    }

    /// Automatically analyze device tracks whose BPM or key neither the
    /// stick's `export.pdb` nor the file's own tags could fill — so a plain
    /// stick shows real numbers instead of a column of "—". Runs in the
    /// background on the memory-capped analysis pool the moment the device
    /// scan lands; results stream back per track (see the drain in
    /// [`App::poll_usb`]) and live only in `usb_analysis` for as long as the
    /// volume stays mounted. Nothing is written: device files aren't catalog
    /// rows, and the stick itself is never touched.
    fn spawn_usb_analysis(&mut self, ctx: &egui::Context) {
        if let Some(c) = &self.usb_analysis_cancel {
            c.store(true, Ordering::Relaxed);
        }
        let pending: Vec<String> = self
            .usb_tracks
            .iter()
            .enumerate()
            .filter(|(i, t)| {
                let pdb = self.usb_pdb_info.get(i);
                let has_bpm = pdb.and_then(|p| p.bpm).or(t.tags.bpm_tag).is_some();
                let has_key = pdb
                    .and_then(|p| p.key.as_deref())
                    .or(t.tags.initial_key_tag.as_deref())
                    .is_some();
                // Waveforms come free off a rekordbox stick's ANLZ files;
                // anything else earns them from our own analyzer, like
                // library rows do.
                let has_wave = pdb.is_some_and(|p| !p.waveform.is_empty());
                (!has_bpm || !has_key || !has_wave)
                    && !self.usb_analysis.contains_key(&t.source_path)
            })
            .map(|(_, t)| t.source_path.clone())
            .collect();
        if pending.is_empty() {
            return;
        }
        self.usb_analysis_progress = (0, pending.len());
        self.status = format!("Analyzing {}…", util::count(pending.len(), "device track"));
        let cancel = Arc::new(AtomicBool::new(false));
        self.usb_analysis_cancel = Some(cancel.clone());
        let (tx, rx) = mpsc::channel::<UsbAnalyzed>();
        self.usb_analysis_rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let run = || {
                pending.par_iter().for_each_init(
                    || tx.clone(),
                    |tx, path| {
                        // Cancellation skips tracks rayon hasn't started;
                        // nothing is sent for them, and dropping the last
                        // sender closes the channel (the drain's Done signal).
                        if cancel.load(Ordering::Relaxed) {
                            return;
                        }
                        let (bpm, key, waveform, waveform_bands) =
                            match analysis::analyze_file(path) {
                                Ok(a) => (a.bpm, a.key, a.waveform_preview, a.waveform_bands),
                                // A failed decode still reports (empty), so
                                // progress reaches the total.
                                Err(_) => (None, None, Vec::new(), Vec::new()),
                            };
                        let _ = tx.send(UsbAnalyzed {
                            path: path.clone(),
                            bpm,
                            key,
                            waveform,
                            waveform_bands,
                        });
                        ctx.request_repaint();
                    },
                );
            };
            match crate::jobs::analysis_pool() {
                Some(pool) => pool.install(run),
                None => run(),
            }
        });
    }

    /// Whether a write to the device at `vol` has to wait, with the reason
    /// put in the status bar: rekordbox is open (it rewrites or deletes a
    /// device library it sees change, which then reads as corrupted), or an
    /// export to that same device is still running and would race the edit.
    /// Every path that writes to a stick asks this first.
    pub(crate) fn stick_write_blocked(&mut self, vol: &Path) -> bool {
        if ordnung_core::usb::rekordbox_running() {
            self.fail("Quit your DJ app first: it rewrites device libraries it sees change.".into());
            return true;
        }
        if self.export_running_to.as_deref() == Some(vol) {
            self.status = "Still writing to this device. Try again when it finishes.".into();
            return true;
        }
        false
    }

    /// Put a stick's export databases back as they were before the last
    /// export (see `edit::restore_previous`), then re-read the device.
    pub(crate) fn usb_restore_previous(&mut self, vol: PathBuf) {
        if self.stick_write_blocked(&vol) {
            return;
        }
        match ordnung_rbdb::edit::restore_previous(&vol) {
            Ok(_) => {
                self.status = "Restored the device's previous library.".into();
                if self.usb_loaded_for.as_deref() == Some(vol.as_path()) {
                    self.usb_loaded_for = None;
                }
            }
            Err(e) => self.fail(format!("Couldn't restore the device's previous library: {e}")),
        }
    }

    /// Apply one playlist edit to the stick backing the current USB view,
    /// writing it straight to the device's export databases, and mirror the
    /// result into the sidebar state. Returns the created id for a `Create`.
    /// Synchronous by design: the write touches only the (small) playlist
    /// tables plus the DLP database, so it lands well inside a frame budget
    /// worth of disk time, and doing it inline means the tree the user sees
    /// is never ahead of what the stick actually holds.
    pub(crate) fn usb_playlist_edit(&mut self, op: edit::PlaylistOp) -> Option<u32> {
        let LibraryView::Usb(vol, _) = self.view.clone() else {
            return None;
        };
        if self.stick_write_blocked(&vol) {
            return None;
        }
        match edit::edit_stick_playlists(&vol, &op) {
            Ok(out) => {
                self.apply_usb_export(&vol, &out.export);
                self.status = "Device playlists updated.".into();
                out.new_id
            }
            Err(e) => {
                self.fail(format!("Device playlist edit failed: {e}"));
                None
            }
        }
    }

    /// Delete a playlist (or folder and subtree) from the stick. If the
    /// deleted node, or one under it, was open, fall back to the
    /// whole-device view.
    pub(crate) fn usb_delete_playlist(&mut self, id: u32) {
        self.usb_playlist_edit(edit::PlaylistOp::Delete { id });
        if let LibraryView::Usb(vol, Some(sel)) = self.view.clone() {
            if !self.usb_playlists.iter().any(|p| p.id == sel) {
                self.view = LibraryView::Usb(vol, None);
            }
        }
    }

    /// Device rows that only the playlist `id` (or the folder's subtree)
    /// lists: deleting the playlist leaves them in no playlist at all.
    pub(crate) fn usb_playlist_orphans(&self, id: u32) -> Vec<Id> {
        let mut subtree = vec![id];
        let mut i = 0;
        while i < subtree.len() {
            let cur = subtree[i];
            i += 1;
            subtree.extend(self.usb_playlists.iter().filter(|p| p.parent_id == cur).map(|p| p.id));
        }
        let (inside, outside): (Vec<_>, Vec<_>) = self
            .usb_playlist_tracks
            .iter()
            .partition(|(pid, _)| subtree.contains(pid));
        let kept: HashSet<usize> = outside.into_iter().flat_map(|(_, v)| v.iter().copied()).collect();
        let orphans: HashSet<usize> =
            inside.into_iter().flat_map(|(_, v)| v.iter().copied()).filter(|i| !kept.contains(i)).collect();
        orphans.into_iter().map(usb_track_id).collect()
    }

    /// Device tracks dropped on one of the device's own playlists, or taken
    /// out of it from the row menu: resolve the synthetic ids to paths
    /// relative to the volume root and apply `op` (`AddTracks` or
    /// `RemoveTracks`) on the stick. The files stay either way.
    pub(crate) fn usb_playlist_tracks_op(
        &mut self,
        pid: u32,
        ids: Vec<Id>,
        op: fn(u32, Vec<String>) -> edit::PlaylistOp,
    ) {
        let LibraryView::Usb(vol, _) = self.view.clone() else {
            return;
        };
        let rel_paths = self.usb_rel_paths(&vol, &ids);
        if rel_paths.is_empty() {
            return;
        }
        self.usb_playlist_edit(op(pid, rel_paths));
    }

    /// Device rows' paths relative to the volume root — the key the stick's
    /// databases match tracks on.
    fn usb_rel_paths(&self, vol: &Path, ids: &[Id]) -> Vec<String> {
        ids.iter()
            .filter_map(|id| usb_track_index(*id))
            .filter_map(|i| self.usb_tracks.get(i))
            .filter_map(|t| {
                Path::new(&t.source_path)
                    .strip_prefix(vol)
                    .ok()
                    .map(|r| r.to_string_lossy().into_owned())
            })
            .collect()
    }

    /// Delete device rows from the stick itself, after the confirm. A
    /// rekordbox export sheds the tracks' rows, playlist entries, analysis
    /// and artwork through [`edit::delete_stick_tracks`]; any file the
    /// export never listed (a plain stick, a stray) is simply removed. The
    /// device is then rescanned, so the view shows what the stick holds.
    pub(crate) fn usb_delete_tracks(&mut self, ids: Vec<Id>) {
        let LibraryView::Usb(vol, _) = self.view.clone() else {
            return;
        };
        if self.stick_write_blocked(&vol) {
            return;
        }
        let paths: Vec<PathBuf> = ids
            .iter()
            .filter_map(|id| usb_track_index(*id))
            .filter_map(|i| self.usb_tracks.get(i))
            .map(|t| PathBuf::from(&t.source_path))
            .collect();
        if ordnung_core::usb::is_rekordbox_export(&vol) {
            let rel_paths = self.usb_rel_paths(&vol, &ids);
            match edit::delete_stick_tracks(&vol, &rel_paths) {
                Err(e) => {
                    self.fail(format!("Device delete failed: {e}"));
                    return;
                }
                // A file whose row was not found would outlive its row as a
                // track the player lists but cannot load; nothing is removed
                // until the view and the stick agree.
                Ok(n) if n < rel_paths.len() => {
                    self.fail(format!(
                        "Device delete stopped: {} of {} tracks are not in the device library as shown. Rescan the device and try again.",
                        rel_paths.len() - n,
                        rel_paths.len()
                    ));
                    self.usb_loaded_for = None;
                    return;
                }
                Ok(_) => {}
            }
        }
        for p in &paths {
            let _ = std::fs::remove_file(p);
        }
        let deleted = paths.iter().filter(|p| !p.exists()).count();
        let failed = paths.len() - deleted;
        let name = vol
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.status = if failed == 0 {
            format!("Deleted {} from {name}.", util::count(deleted, "track"))
        } else {
            format!(
                "Deleted {} from {name}; {} couldn't be removed.",
                util::count(deleted, "track"),
                util::count(failed, "file")
            )
        };
        self.rows.retain(|r| !ids.contains(&r.id));
        self.selection.retain(|id| !ids.contains(id));
        if self.selected.is_some_and(|id| ids.contains(&id)) {
            self.selected = None;
        }
        // Drop the scan cache: poll_usb re-reads the stick (instantly from
        // its pdb, then the file scan), the same path Rescan takes.
        self.usb_loaded_for = None;
    }

    /// "Convert for older players": the tracks on the stick (or just the
    /// given device rows) that a CDJ-2000-era player can't play — FLAC, or
    /// audio above 48 kHz — are listed for conversion to 16-bit AIFF in
    /// place, behind a confirm; their rows, cues, grids, artwork and
    /// playlist entries stay with them (see `jobs::run_usb_convert`).
    pub(crate) fn usb_convert_for_players(&mut self, vol: PathBuf, ids: Option<Vec<Id>>) {
        if self.is_busy() {
            self.status = "Another job is running — try again when it finishes.".into();
            return;
        }
        let export = match ordnung_rbdb::pdb::read_stick(&vol) {
            Ok(e) => e,
            Err(e) => {
                self.fail(format!("Couldn't read the device's export: {e}"));
                return;
            }
        };
        let only: Option<Vec<String>> = ids.map(|ids| {
            self.usb_rel_paths(&vol, &ids)
                .into_iter()
                .map(|p| p.to_lowercase())
                .collect()
        });
        let mut rel_paths: Vec<String> = export
            .tracks
            .values()
            .filter(|t| {
                ordnung_rbdb::export::stick_transcode_for(
                    ordnung_rbdb::export::PlayerTarget::Classic,
                    t,
                )
                .is_some()
            })
            .map(|t| t.file_path.trim_start_matches('/').to_string())
            .filter(|p| only.as_ref().map_or(true, |o| o.contains(&p.to_lowercase())))
            .collect();
        rel_paths.sort();
        if rel_paths.is_empty() {
            self.status = if only.is_some() {
                "The selected tracks already play on older players.".into()
            } else {
                "Every track on this device already plays on older players.".into()
            };
            return;
        }
        if !ordnung_core::convert::ffmpeg_available() {
            self.fail("Converting needs ffmpeg, which isn't installed yet.".into());
            return;
        }
        self.confirm_usb_convert = Some((vol, rel_paths));
    }

    /// Mirror a freshly written device export into the sidebar state:
    /// playlist nodes, plus each playlist's members resolved back to
    /// `usb_tracks` indices by relative path (case-insensitively; the volume
    /// is FAT32) — the same join the device scan itself uses.
    fn apply_usb_export(&mut self, vol: &Path, export: &ordnung_rbdb::pdb::RbExport) {
        let by_rel = usb_rel_index(vol, &self.usb_tracks);
        self.usb_playlists = export.playlists.clone();
        self.usb_playlist_tracks = usb_playlist_tracks(export, &by_rel);
        self.usb_tree_edited = true;
        // The visible table may be showing the playlist that just changed.
        self.reload();
    }

    /// The running export's plan for this stick (`JobMsg::UsbPlan`): its
    /// playlist nodes join the sidebar tree now, empty, and fill through
    /// [`Self::usb_live_landed`] as the files copy, the way rekordbox shows
    /// a sync. `replace` drops the stick's current tree first, as the
    /// export will. The rescan after the job replaces all of it with what
    /// the stick then says.
    #[cfg(feature = "usb-export")]
    pub(crate) fn usb_live_plan(
        &mut self,
        vol: &Path,
        playlists: Vec<ordnung_rbdb::pdb::RbPlaylist>,
        replace: bool,
    ) {
        if self.usb_loaded_for.as_deref() != Some(vol) {
            return;
        }
        if replace {
            self.usb_playlists.clear();
            self.usb_playlist_tracks.clear();
        }
        for p in playlists {
            if !p.is_folder {
                self.usb_playlist_tracks.insert(p.id, Vec::new());
            }
            match self.usb_playlists.iter_mut().find(|e| e.id == p.id) {
                Some(e) => {
                    e.parent_id = p.parent_id;
                    e.name = p.name;
                }
                None => self.usb_playlists.push(p),
            }
        }
    }

    /// One exported track's file is on the stick (`JobMsg::UsbLanded`): its
    /// row joins the device listing (or refreshes the row the stick already
    /// had at that path), its catalog analysis stands in for the pdb's until
    /// the rescan, and it appears in the playlists it was exported to.
    #[cfg(feature = "usb-export")]
    pub(crate) fn usb_live_landed(
        &mut self,
        vol: &Path,
        track: ScannedTrack,
        analyzed: UsbAnalyzed,
        lists: &[u32],
    ) {
        if self.usb_loaded_for.as_deref() != Some(vol) {
            return;
        }
        // By path, case-insensitively: the volume is FAT32.
        let want = track.source_path.to_lowercase();
        let i = match self.usb_tracks.iter().position(|t| t.source_path.to_lowercase() == want) {
            Some(i) => {
                self.usb_tracks[i] = track;
                // The pdb's numbers and art are the old export's: the row
                // reads the catalog's until the rescan, its cover re-decodes.
                self.usb_pdb_info.remove(&i);
                self.cover_cache.remove(&usb_track_id(i));
                i
            }
            None => {
                self.usb_tracks.push(track);
                self.usb_tracks.len() - 1
            }
        };
        self.usb_analysis.insert(analyzed.path.clone(), analyzed);
        for pid in lists {
            let members = self.usb_playlist_tracks.entry(*pid).or_default();
            if !members.contains(&i) {
                members.push(i);
            }
        }
    }

    /// Transfer device rows into the local library: resolve the (synthetic)
    /// ids to their files on the stick and hand them to the copy-then-import
    /// job. The destination is the library root; an install that never picked
    /// one gets the folder dialog here, and the choice is kept — this is the
    /// same "where does my music live?" question the tour asks.
    pub(crate) fn usb_add_to_library(&mut self, ctx: egui::Context, ids: Vec<Id>) {
        if self.is_busy() {
            self.status = "Another job is running — try again when it finishes.".into();
            return;
        }
        let LibraryView::Usb(vol, _) = self.view.clone() else {
            return;
        };
        // Resolve through the visible rows so the copy order matches what the
        // user sees (and ids that scrolled out of a filtered view still work
        // via the track list itself).
        let mut sources: Vec<PathBuf> = self
            .rows
            .iter()
            .filter(|r| ids.contains(&r.id))
            .map(|r| r.source_path.clone())
            .collect();
        if sources.is_empty() {
            sources = ids
                .iter()
                .filter_map(|id| usb_track_index(*id))
                .filter_map(|i| self.usb_tracks.get(i))
                .map(|t| PathBuf::from(&t.source_path))
                .collect();
        }
        if sources.is_empty() {
            return;
        }
        self.transfer_to_library(ctx, sources, vol, None);
    }

    /// Copy `sources` off the stick into the library root, asking for the
    /// root (and keeping the answer) the first time a copy needs one. The
    /// panel runs off the frame (see [`crate::pick`]), so with no root yet
    /// the copy resumes when the pick settles.
    fn transfer_to_library(
        &mut self,
        ctx: egui::Context,
        sources: Vec<PathBuf>,
        vol: PathBuf,
        playlist: Option<String>,
    ) {
        match self.config.library_root.clone() {
            Some(dest) => self.spawn_usb_transfer(ctx, sources, vol, dest, playlist),
            None => self.open_panel(
                pick::Panel::Folder,
                pick::Then::LibraryRootFor {
                    sources,
                    vol,
                    playlist,
                },
            ),
        }
    }

    /// Open a file panel off the frame; `then` runs with the answer once it
    /// settles (see [`crate::pick`]). One panel at a time: the panel is
    /// modal, so a second click while one is up can only have been meant
    /// for it, and is answered with a status line instead.
    pub(crate) fn open_panel(&mut self, panel: pick::Panel, then: pick::Then) {
        if self.pending_pick.is_some() {
            self.status = "A file window is already open.".into();
            return;
        }
        self.pending_pick = Some(pick::open(panel, then, self.egui_ctx.clone()));
    }

    /// Run what a settled file panel was opened for, with the paths it
    /// returned (see [`crate::pick`]). A cancelled panel runs nothing.
    fn settle_panel(&mut self, ctx: &egui::Context) {
        let Some(paths) = self.pending_pick.as_ref().and_then(pick::Pending::poll) else {
            return;
        };
        let then = self.pending_pick.take().expect("polled above").then;
        let first = paths.first().cloned();
        use pick::Then;
        match then {
            Then::ImportFiles => {
                if !paths.is_empty() {
                    self.spawn_import_into(ctx.clone(), paths, None);
                }
            }
            Then::ScanFolder => {
                if let Some(dir) = first {
                    self.spawn_scan(ctx.clone(), dir);
                }
            }
            Then::Relocate => {
                if let Some(dir) = first {
                    self.spawn_relocate(ctx.clone(), dir);
                }
            }
            Then::LibraryRootFor {
                sources,
                vol,
                playlist,
            } => {
                if let Some(dest) = first {
                    self.config.library_root = Some(dest.clone());
                    let _ = self.config.save();
                    self.spawn_usb_transfer(ctx.clone(), sources, vol, dest, playlist);
                }
            }
            Then::LibraryRoot => {
                if let Some(dir) = first {
                    self.config.library_root = Some(dir);
                    if self.save_config() {
                        self.status = "Library folder set. Scan for new songs to import it.".into();
                    }
                }
            }
            Then::TourLibraryRoot => {
                if let (Some(dir), Some(t)) = (first, self.tour.as_mut()) {
                    t.library_root = Some(dir);
                }
            }
            Then::ConvertOutDir => {
                if let (Some(dir), Some(m)) = (first, self.convert_modal.as_mut()) {
                    m.out_dir = Some(dir);
                }
            }
            Then::BatchConvertOutDir => {
                if let (Some(dir), Some(m)) = (first, self.batch_convert.as_mut()) {
                    m.out_dir = Some(dir);
                }
            }
            Then::ConvertSettingOutDir => {
                if let Some(dir) = first {
                    self.config.convert_out_dir = Some(dir);
                    self.save_config();
                }
            }
            Then::SaveTrackList { text, count } => {
                if let Some(path) = first {
                    match std::fs::write(&path, text) {
                        Ok(()) => {
                            self.status = format!("Saved {} to {}.", util::count(count, "track"), path.display())
                        }
                        Err(e) => self.fail(format!("Couldn't write the track list: {e}")),
                    }
                }
            }
            Then::BackupCatalog => {
                if let Some(path) = first {
                    self.spawn_backup(ctx.clone(), path);
                }
            }
            Then::RestoreCatalog => {
                if let Some(path) = first {
                    self.restore_catalog(path);
                }
            }
        }
    }

    /// Copy one device playlist into the library and recreate it locally:
    /// the tracks (in playlist order) go through the normal transfer/import
    /// path, then a same-named local playlist is created holding them.
    pub(crate) fn import_usb_playlist(&mut self, ctx: egui::Context, pid: u32) {
        if self.is_busy() {
            self.status = "Another job is running — try again when it finishes.".into();
            return;
        }
        let LibraryView::Usb(vol, _) = self.view.clone() else {
            return;
        };
        let Some(name) = self
            .usb_playlists
            .iter()
            .find(|p| p.id == pid)
            .map(|p| p.name.clone())
        else {
            return;
        };
        let sources: Vec<PathBuf> = self
            .usb_playlist_tracks
            .get(&pid)
            .into_iter()
            .flatten()
            .filter_map(|i| self.usb_tracks.get(*i))
            .map(|t| PathBuf::from(&t.source_path))
            .collect();
        if sources.is_empty() {
            self.status = "That playlist has no tracks on the device.".into();
            return;
        }
        self.transfer_to_library(ctx, sources, vol, Some(name));
    }

    /// Everything exporting playlist `id` would put on a stick, computed from
    /// the loaded sidebar tree: (ids to pass to the exporter, human label,
    /// unique track count, playlist count). Folders count their descendant
    /// playlists, not themselves.
    #[cfg(feature = "usb-export")]
    pub(crate) fn playlist_export_scope(&self, ids: &[Id]) -> (Vec<Id>, String, usize, usize) {
        let mut nodes = ids.to_vec();
        let mut i = 0;
        while i < nodes.len() {
            let cur = nodes[i];
            i += 1;
            nodes.extend(
                self.playlists
                    .iter()
                    .filter(|p| p.parent == Some(cur))
                    .map(|p| p.id),
            );
        }
        let mut seen = std::collections::HashSet::new();
        let mut n_tracks = 0usize;
        let mut n_playlists = 0usize;
        for p in self.playlists.iter().filter(|p| nodes.contains(&p.id)) {
            if p.is_folder {
                continue;
            }
            n_playlists += 1;
            for t in &p.track_ids {
                if seen.insert(*t) {
                    n_tracks += 1;
                }
            }
        }
        let node = self.playlists.iter().find(|p| ids.first() == Some(&p.id));
        let name = node.map(|p| p.name.clone()).unwrap_or_default();
        let label = if ids.len() > 1 {
            "the selection".to_string()
        } else if node.is_some_and(|p| p.is_folder) {
            format!("folder \u{201C}{name}\u{201D}")
        } else {
            format!("playlist \u{201C}{name}\u{201D}")
        };
        (ids.to_vec(), label, n_tracks, n_playlists)
    }

    /// Raise the export confirmation for a playlist (and, for a folder, its
    /// descendants): the one export that can replace a stick, so it asks.
    #[cfg(feature = "usb-export")]
    pub(crate) fn confirm_playlist_export(&mut self, ids: Vec<Id>, dest: PathBuf) {
        let (playlist_ids, scope, n_tracks, n_playlists) = self.playlist_export_scope(&ids);
        self.export_confirm = Some(ExportConfirm {
            dest,
            playlist_ids,
            scope,
            n_tracks,
            n_playlists,
            // Sending one playlist adds it to the stick, rekordbox-style.
            replace: false,
        });
    }

    /// Rows dropped on a stick's tab, into one of its playlists
    /// (`usb_playlist`), or sent from a row's menu: added to the stick right
    /// away, no dialog, the way dropping a track on a device in rekordbox
    /// just adds it. The status line says what is going where; the export
    /// options (older-player conversion, the player comment) are the ones
    /// in Settings.
    #[cfg(feature = "usb-export")]
    pub(crate) fn add_to_stick(
        &mut self,
        ctx: &egui::Context,
        ids: Vec<Id>,
        dest: PathBuf,
        usb_playlist: Option<u32>,
    ) {
        let usb_playlist = usb_playlist.map(|pid| {
            let name = self
                .usb_playlists
                .iter()
                .find(|p| p.id == pid)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "playlist".into());
            (pid, name)
        });
        let scope = match ids.as_slice() {
            [id] => self
                .rows
                .iter()
                .find(|r| r.id == *id)
                .map(|r| format!("\u{201C}{} – {}\u{201D}", r.artist, r.title))
                .unwrap_or_else(|| "1 track".into()),
            _ => format!("{} tracks", ids.len()),
        };
        let player = self.export_player();
        self.spawn_export(
            ctx.clone(),
            dest,
            Vec::new(),
            ids,
            usb_playlist,
            scope,
            false,
            false,
            player,
        );
    }

    /// Rewrite a stick's rows for the tracks the library also holds from
    /// the library's current data: a merge export of just those tracks,
    /// which the exporter lands on their existing slots (same id, file and
    /// ANLZ files, no audio copy) by `/Contents` file name, the key it
    /// matches on. Tags, key, grid, cues and cover follow the library;
    /// tracks only on the stick stay as they are.
    #[cfg(feature = "usb-export")]
    pub(crate) fn update_stick_from_library(&mut self, vol: PathBuf) {
        let on_stick = match ordnung_rbdb::pdb::read_stick(&vol) {
            Ok(export) => export,
            Err(e) => {
                self.fail(format!("Couldn't read the device's export: {e}"));
                return;
            }
        };
        let paths = match Catalog::open(&self.db_path).and_then(|c| c.track_paths()) {
            Ok(p) => p,
            Err(e) => {
                self.fail(format!("Couldn't read the catalog: {e}"));
                return;
            }
        };
        let stick = on_stick.tracks.values().map(|t| {
            let size = std::fs::metadata(vol.join(t.file_path.trim_start_matches('/'))).map_or(0, |m| m.len());
            (t.file_path.as_str(), size)
        });
        let ids = shared_track_ids(stick, &paths);
        if ids.is_empty() {
            self.status = "None of this device's tracks are in the library.".into();
            return;
        }
        // Rewrites every shared track's cues and grid on the stick, so it
        // asks first (see `draw_usb_update_confirm`).
        self.confirm_usb_update = Some((vol, ids));
    }

    /// The library id this install stamps on sticks it writes (see
    /// `ExportOptions::master_db_id`), minted once and kept in the config.
    #[cfg(feature = "usb-export")]
    pub(crate) fn export_db_id(&mut self) -> u32 {
        if self.config.export_db_id == 0 {
            use std::hash::{BuildHasher, Hasher};
            let r = std::collections::hash_map::RandomState::new().build_hasher().finish();
            self.config.export_db_id = (r as u32).max(1);
            self.save_config();
        }
        self.config.export_db_id
    }

    /// The player generation exports convert for, from Settings.
    #[cfg(feature = "usb-export")]
    pub(crate) fn export_player(&self) -> ordnung_rbdb::export::PlayerTarget {
        if self.config.export_convert_for_older_players {
            ordnung_rbdb::export::PlayerTarget::Classic
        } else {
            ordnung_rbdb::export::PlayerTarget::Modern
        }
    }

    /// The export doesn't exist in this build (see the `usb-export` feature):
    /// nothing offers it, so nothing reaches here.
    #[cfg(not(feature = "usb-export"))]
    pub(crate) fn confirm_playlist_export(&mut self, _: Vec<Id>, _: PathBuf) {}

    #[cfg(not(feature = "usb-export"))]
    pub(crate) fn add_to_stick(&mut self, _: &egui::Context, _: Vec<Id>, _: PathBuf, _: Option<u32>) {}

    /// Save a local playlist's tracks as a text file (save-dialog gated).
    pub(crate) fn save_playlist_text(&mut self, id: Id) {
        let Some(pl) = self.playlists.iter().find(|p| p.id == id).cloned() else {
            return;
        };
        let entries: Vec<util::TrackListEntry> =
            match Catalog::open(&self.db_path).and_then(|cat| {
                let mut tracks = cat.list_playlist_tracks(id, None)?;
                cat.attach_analyses(&mut tracks)?;
                Ok(tracks)
            }) {
                Ok(tracks) => tracks
                    .iter()
                    .map(|t| {
                        let file = Path::new(&t.source_path)
                            .file_stem()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        util::TrackListEntry {
                            artist: t.tags.artist.clone().unwrap_or_default(),
                            title: t.tags.title.clone().unwrap_or(file),
                            album: t.tags.album.clone().unwrap_or_default(),
                            bpm: t
                                .analysis
                                .as_ref()
                                .and_then(|a| a.bpm)
                                .map(|b| format!("{b:.1}"))
                                .unwrap_or_default(),
                            key: t
                                .analysis
                                .as_ref()
                                .and_then(|a| a.key)
                                .map(|k| k.camelot().label())
                                .unwrap_or_default(),
                            duration: t
                                .properties
                                .as_ref()
                                .map(|p| crate::player::fmt_duration(p.duration_ms))
                                .unwrap_or_default(),
                        }
                    })
                    .collect(),
                Err(e) => {
                    self.fail(format!("Couldn't read that playlist's tracks: {e}"));
                    return;
                }
            };
        self.write_track_list(&pl.name, entries);
    }

    /// Save a device playlist's tracks as a text file (save-dialog gated).
    pub(crate) fn save_usb_playlist_text(&mut self, pid: u32) {
        let Some(name) = self
            .usb_playlists
            .iter()
            .find(|p| p.id == pid)
            .map(|p| p.name.clone())
        else {
            return;
        };
        let entries: Vec<util::TrackListEntry> = self
            .usb_playlist_tracks
            .get(&pid)
            .into_iter()
            .flatten()
            .filter_map(|i| self.usb_tracks.get(*i).map(|t| (*i, t)))
            .map(|(i, t)| {
                let info = self.usb_pdb_info.get(&i);
                let file = Path::new(&t.source_path)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                util::TrackListEntry {
                    artist: t.tags.artist.clone().unwrap_or_default(),
                    title: t.tags.title.clone().unwrap_or(file),
                    album: t.tags.album.clone().unwrap_or_default(),
                    bpm: info
                        .and_then(|p| p.bpm)
                        .map(|b| format!("{b:.1}"))
                        .unwrap_or_default(),
                    key: info.and_then(|p| p.key.clone()).unwrap_or_default(),
                    duration: crate::player::fmt_duration(t.properties.duration_ms),
                }
            })
            .collect();
        self.write_track_list(&name, entries);
    }

    /// Shared tail of the two track-list savers: pick a destination, write.
    fn write_track_list(&mut self, name: &str, entries: Vec<util::TrackListEntry>) {
        if entries.is_empty() {
            self.status = "That playlist has no tracks to list.".into();
            return;
        }
        self.open_panel(
            pick::Panel::Save {
                file_name: format!("{name}.txt"),
            },
            pick::Then::SaveTrackList {
                text: util::track_list_text(name, &entries),
                count: entries.len(),
            },
        );
    }

    /// Build table rows for the active USB view straight from the scanned
    /// device tracks (synthetic ids — see [`usb_track_id`]). Mirrors
    /// `load_rows` field-for-field, but analysis-derived columns (waveform,
    /// quality, Added) stay empty: these files aren't in the catalog. BPM and
    /// key prefer what the stick's own `export.pdb` says rekordbox analyzed
    /// (the numbers the player displays), falling back to the files' tags on
    /// plain sticks. Key names are folded into Camelot when they parse —
    /// Camelot is the display contract — and shown verbatim when they don't.
    pub(crate) fn usb_rows(&self) -> Vec<TrackRow> {
        let LibraryView::Usb(_, playlist) = &self.view else {
            return Vec::new();
        };
        let indices: Vec<usize> = match playlist {
            Some(pid) => self
                .usb_playlist_tracks
                .get(pid)
                .cloned()
                .unwrap_or_default(),
            None => (0..self.usb_tracks.len()).collect(),
        };
        let filter = self.filter.trim().to_lowercase();
        let now = crate::util::unix_now();
        indices
            .into_iter()
            .filter_map(|i| {
                let t = self.usb_tracks.get(i)?;
                if !filter.is_empty() {
                    let hay = format!(
                        "{} {} {} {} {}",
                        t.tags.artist.as_deref().unwrap_or_default(),
                        t.tags.title.as_deref().unwrap_or_default(),
                        t.tags.album.as_deref().unwrap_or_default(),
                        t.tags.genre.as_deref().unwrap_or_default(),
                        t.source_path.to_lowercase()
                    )
                    .to_lowercase();
                    if !hay.contains(&filter) {
                        return None;
                    }
                }
                let pdb = self.usb_pdb_info.get(&i);
                let added_at = pdb.and_then(|p| p.added_at);
                // Ordnung's own background analysis (see `spawn_usb_analysis`)
                // fills whatever the stick's pdb and the file's tags left blank.
                let analyzed = self.usb_analysis.get(&t.source_path);
                let key_name = pdb
                    .and_then(|p| p.key.clone())
                    .or_else(|| t.tags.initial_key_tag.clone());
                // Through the canonical parser (classical, Camelot and Open
                // Key notations all appear in the wild); an unparseable name
                // ("Unknown") shows verbatim and sorts to the end.
                let parsed = key_name
                    .as_deref()
                    .and_then(ordnung_core::model::key::Key::parse)
                    .or_else(|| analyzed.and_then(|a| a.key));
                let key = match (parsed, key_name) {
                    (Some(k), _) => k.display(),
                    (None, Some(raw)) => raw,
                    (None, None) => "—".into(),
                };
                let camelot = parsed.map(|k| k.camelot());
                let bpm_val = pdb
                    .and_then(|p| p.bpm)
                    .or(t.tags.bpm_tag)
                    .or_else(|| analyzed.and_then(|a| a.bpm));
                Some(TrackRow {
                    bpm: bpm_val
                        .map(|b| format!("{b:.2}"))
                        .unwrap_or_else(|| "—".into()),
                    key,
                    // The song's tags, under the key the tag store uses
                    // (see `crates::track_song_key`): a device track is
                    // matched to no record, so the song alone. The added
                    // date is the pdb row's, when the stick carries one.
                    tags: self.tag_words(&crate::crates::track_song_key(
                        t.tags.artist.as_deref().unwrap_or(""),
                        t.tags.title.as_deref().unwrap_or(""),
                        None,
                    )),
                    added: added_at
                        .map(|ts| crate::table::fmt_added(ts, now))
                        .unwrap_or_else(|| "—".into()),
                    added_at: added_at.unwrap_or(0),
                    // The stick's own ANLZ waveform first (free, matches what
                    // the player draws); our analyzer's when the export never
                    // had one.
                    waveform: Arc::new(
                        pdb.filter(|p| !p.waveform.is_empty())
                            .map(|p| p.waveform.clone())
                            .or_else(|| analyzed.map(|a| a.waveform.clone()))
                            .unwrap_or_default(),
                    ),
                    waveform_bands: Arc::new(
                        pdb.filter(|p| !p.waveform.is_empty())
                            .map(|p| p.waveform_bands.clone())
                            .or_else(|| analyzed.map(|a| a.waveform_bands.clone()))
                            .unwrap_or_default(),
                    ),
                    // The scan already extracted the file's embedded art into
                    // `cover_thumb`; the cover cell decodes it straight from
                    // there (see `load_usb_thumb`) instead of the catalog. On
                    // the instant pdb-built view the export's pre-extracted
                    // ARTWORK JPEG stands in until the file scan lands.
                    has_cover: t.cover_thumb.is_some()
                        || pdb.is_some_and(|p| p.artwork_path.is_some()),
                    bpm_val,
                    key_sort: camelot.map(|c| u16::from(c.number) * 2 + u16::from(c.major)),
                    camelot,
                    ..TrackRow::from_tags(
                        usb_track_id(i),
                        t.format,
                        t.tags.clone(),
                        Some(&t.properties),
                        t.source_path.clone(),
                    )
                })
            })
            .collect()
    }

    /// Select every row currently visible (`self.rows` is already narrowed to
    /// the active view and column filters), promoting the first row to primary
    /// when nothing was focused. Shared by ⌘A and the Edit ▸ Select All item.
    pub(crate) fn select_all_visible(&mut self) {
        self.selection = self.rows.iter().map(|r| r.id).collect();
        if self.selected.is_none() {
            if let Some(first) = self.rows.first().map(|r| r.id) {
                self.set_primary(Some(first));
            }
        }
    }

    /// Play/pause whatever is currently sounding. Shared by the space bar and
    /// the Playback menu.
    ///
    /// A record's video answers first while one is loaded (see
    /// [`App::sounding`]): without that the request would fall through and
    /// start an unrelated local track *over* the video.
    pub(crate) fn toggle_play_pause(&mut self) {
        if self.sounding() == Some(Sound::Video) {
            webview::toggle_pause();
        } else if self.now_playing.is_some() {
            self.claim_sound(Sound::Player);
            if let Some(a) = &mut self.audio {
                a.toggle_pause();
            }
        } else if let Some(id) = self.selected {
            if let Some(path) = self
                .rows
                .iter()
                .find(|r| r.id == id)
                .map(|r| r.source_path.clone())
            {
                self.play_track(id, path);
            }
        }
    }
}

/// The launch entrance: the first view fades in and rises [`LAUNCH_ENTER_RISE`]
/// into place over this long. The scale of the search popup's rows.
const LAUNCH_ENTER_ANIM: f32 = 0.18;
const LAUNCH_ENTER_RISE: f32 = space::S3;

/// Tightest usable global zoom. Below this the row text falls under the
/// legible floor on a laptop panel.
const MIN_UI_ZOOM: f32 = 0.8;
/// Loosest usable global zoom. Above this the inspector and table no longer
/// fit side by side on a 13-inch screen.
const MAX_UI_ZOOM: f32 = 1.5;

/// Width of the inspector's pull tab (`draw_inspector_tab`), which overlays
/// the content's top-right corner: chrome drawn up there keeps clear of it.
pub(crate) const INSPECTOR_TAB_W: f32 = 18.0;

/// Where the toolbar's controls may start, in native points from the window's
/// left edge: the zoom light's right edge (69) plus a gap, on the 8-pt grid.
/// The lights float over the toolbar row since the native title bar is folded
/// into the content (`main.rs`). Native points, not egui's: the UI zoom
/// (Cmd +/-) scales egui's, AppKit's stay put.
const TRAFFIC_LIGHTS_W: f32 = 80.0;

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        // Snappier wheel scrolling: front-load part of each coarse wheel step
        // so the view answers a flick right away instead of easing in.
        let line_speed = ctx.options(|o| o.line_scroll_speed);
        crate::util::snap_wheel_events(&mut raw_input.events, line_speed);
        // A native drag-out took the gesture: AppKit keeps its mouse-up, so
        // give egui the release here (see the dispatch in `update_inner`).
        if let Some(pos) = self.native_drag_release.take() {
            raw_input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: raw_input.modifiers,
            });
        }
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let first = !self.menu_installed;
        if ctx.input(|i| !i.events.is_empty()) {
            util::note_input();
        }
        self.update_inner(ctx, frame);
        if first {
            util::mark("first frame built");
            util::finish_startup();
        }
        // Where the keyboard ended up, for the next pass's Escape (see
        // `ui::escape`).
        crate::ui::escape::end_pass(ctx);
        // Every surface has painted: make this frame's frosted backdrops
        // from what lies under each, before egui draws the frame.
        crate::ui::glass::render(ctx);
    }
}

impl App {
    fn update_inner(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        // The launch entrance starts on the pass after the audio device opened
        // (below), so that stall cannot freeze it midway.
        if !self.audio_pending && self.entered_at.is_none() {
            self.entered_at = Some(ctx.input(|i| i.time));
        }
        // Install the native menu bar on the first frame. It has to wait for a
        // frame rather than happen before `run_native`: the `NSApplication`
        // whose main menu we replace doesn't exist until eframe/winit has
        // created it, and AppKit would otherwise install its own stub over ours.
        if !self.menu_installed {
            self.menu_installed = true;
            util::mark("first frame begins");
            crate::macos_menu::install();
            // The pass after this one builds the audio engine; make it come
            // at once rather than on the next mouse move.
            ctx.request_repaint();
        } else if self.audio_pending {
            // The output device is opened on the second pass, once the first
            // frame is on screen: CoreAudio takes 75-200 ms to hand over a
            // stream (measured in `startup.log`), which held the window back
            // for that long, and before the window exists nothing can have
            // asked to play. The saved level and key lock go on at once, so
            // the first track plays as the knob shows it.
            self.audio_pending = false;
            self.audio = AudioEngine::new(ctx.clone());
            if let Some(a) = &mut self.audio {
                a.set_volume(self.config.volume);
                a.set_key_lock(self.config.key_lock);
            }
            self.apply_mid_start();
            util::mark("audio engine + media controls");
            // The pass after this one starts the launch entrance.
            ctx.request_repaint();
        }
        self.settle_panel(ctx);
        // The file-drop landing zones are re-recorded by whatever draws them
        // this frame; a view that draws neither must not inherit last frame's.
        self.table_screen_rect = None;
        self.playlist_screen_rects.clear();
        self.nav_screen_rect = None;
        // Keep the global UI zoom (Cmd +/-, applied by egui at the start of
        // the pass) inside a usable band. egui's own bounds are 0.2x..5x, which
        // lets one held keystroke shrink the table to a smear or blow a single
        // row past the window. Clamping here also catches an out-of-range zoom
        // restored from a previous session's persisted memory.
        {
            let zoom = ctx.zoom_factor();
            let clamped = zoom.clamp(MIN_UI_ZOOM, MAX_UI_ZOOM);
            if clamped != zoom {
                ctx.set_zoom_factor(clamped);
            }
        }
        // Drop cover textures evicted during the PREVIOUS frame. Doing it here —
        // before anything paints or uploads — guarantees the frame that painted
        // them has already been submitted to the GPU (see `tex_graveyard`).
        self.tex_graveyard.clear();
        // Closed windows and menus let their backdrop textures go.
        crate::ui::glass::sweep(ctx);
        // Every lane drains every frame; any can change the rows.
        let worker_changed = self.poll_worker();
        if let Some(bundle) = self.relaunch_bundle.take() {
            // The new bundle is in place; a detached shell opens it once
            // this process is gone.
            ordnung_core::update::relaunch(&bundle);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let vinyl_changed = self.poll_vinyl_edits();
        let analysis_changed = self.poll_analysis();
        if worker_changed || vinyl_changed || analysis_changed {
            self.reload();
            self.refresh_selected();
            // A finished analysis job may have re-gridded the loaded track;
            // swap the lane's grid/waveform in place so the result is visible
            // without reloading the track.
            self.refresh_now_playing_analysis();
            self.recount_missing();
            // `reload` has just refreshed `edited_count`. If an automatic write
            // ran and tracks are still pending, those files can't be written —
            // latch the count so auto-write doesn't spin on them every frame.
            if self.auto_write_pending_latch {
                self.auto_write_pending_latch = false;
                self.auto_write_stalled_at = (self.edited_count > 0).then_some(self.edited_count);
            }
        }
        // Auto-write: with the setting on, edits that landed outside the
        // inspector (Discogs enrichment, bulk fetches) still leave tracks
        // pending a file write. Flush them as soon as the worker channel is
        // free — one job at a time, and never on top of a running job, since
        // `job_rx` is shared. `edited_count` is refreshed by `reload`, so this
        // sees a fresh number and settles back to zero once the write lands.
        if self.config.auto_write_tags
            && self.edited_count > 0
            && !self.is_busy()
            && self.auto_write_stalled_at != Some(self.edited_count)
        {
            self.auto_write_job = true;
            self.spawn_write_edits(ctx.clone());
        }
        self.poll_missing();
        self.row_sources.take_envelopes(&mut self.rows);
        self.poll_seller_meta();
        self.poll_covers(ctx);
        self.poll_thumbs(ctx);
        self.poll_vinyl_covers(ctx);
        self.poll_search_covers(ctx);
        self.poll_artwork_save(ctx);
        // Settle a pending "wantlist it, matching first" request. This is the
        // path that actually fires it in the normal case: the flush inside
        // `poll_artwork_save` runs while the fetch job still owns the shared job
        // channel, so it defers, and this retries once `poll_worker` has drained
        // `Done` and freed it. It also covers a fetch that never queued a picker
        // at all (no candidates, or cancelled). No-op when nothing is pending.
        if !self.is_busy() && !self.artwork_saving && self.artwork_queue.is_empty() {
            self.flush_wantlist_after_fetch(ctx);
        } else if !self.wantlist_after_fetch.is_empty() {
            // Still blocked (the fetch's `Done` hasn't drained, or auto-write
            // took the channel first). Keep the frames coming so the retry above
            // gets its chance without waiting on the next mouse move.
            ctx.request_repaint();
        }
        self.poll_discogs_identity();
        self.poll_metadata_preview();
        self.poll_link_fetch();
        self.poll_vinyl_sheet();
        self.poll_sheet_price();
        self.poll_sheet_bandcamp();
        self.poll_versions();
        self.poll_browse_page();
        self.poll_dig();
        self.poll_records();
        self.poll_dig_primed();
        self.poll_dig_ids();
        self.poll_dig_covers(ctx);
        self.drive_video_player(ctx);
        self.drive_radio(ctx, frame);

        // Fade an idle status message out of the bottom-left bar after a short
        // while, so a one-off "Synced…/Done…" note doesn't linger forever. We
        // never expire it mid-job (the running status is live state); the timer
        // restarts whenever the message text changes. A repaint is scheduled so
        // the bar clears on its own even when the app is otherwise idle.
        const STATUS_TTL: f64 = 15.0;
        if self.status != self.status_last {
            self.status_last = self.status.clone();
            self.status_shown_at = ctx.input(|i| i.time);
        }
        if !self.status.is_empty() && !self.is_busy() {
            let age = ctx.input(|i| i.time) - self.status_shown_at;
            if age >= STATUS_TTL {
                self.status.clear();
                self.status_last.clear();
            } else {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(STATUS_TTL - age));
            }
        }

        // Notice a view change made anywhere last frame, for the back arrow.
        self.record_history();
        // ⌘[ and ⌘] step back and forward through the views selected, as in
        // a browser, and so do a mouse's side buttons.
        let (go_back, go_fwd) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::OpenBracket)
                    || i.pointer.button_pressed(egui::PointerButton::Extra1),
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::CloseBracket)
                    || i.pointer.button_pressed(egui::PointerButton::Extra2),
            )
        });
        if go_back {
            self.history_go(true, ctx);
        }
        if go_fwd {
            self.history_go(false, ctx);
        }

        // Cmd/Ctrl+A selects every visible row in the current view or playlist
        // (`self.rows` is already narrowed to the active tab and column filters).
        // Skip it while a text field — search, per-column filter — owns the
        // keyboard so the shortcut keeps its in-field "select all text" meaning.
        if !crate::ui::field::wants_keyboard_input(ctx)
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A))
        {
            self.select_all_visible();
        }

        // Cmd/Ctrl+W: close the frontmost "window" — the floating Settings window
        // if it's open, otherwise the app window itself (Ordnung is single-window,
        // so that quits like the red traffic-light button). Transient confirmation
        // dialogs already close with Escape.
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::W)) {
            if self.settings_open {
                self.settings_open = false;
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }

        // Cmd/Ctrl+F puts the caret in the toolbar search box — the standard
        // "Find" chord, and the fastest way into the one control that answers
        // "where is this?" for both halves of the library.
        //
        // Unlike ⌘A this is *not* gated on `wants_keyboard_input`: ⌘F has no
        // in-field meaning to protect, and pressing it while some other field
        // has focus should still take you to the search box. The flag is read
        // by the toolbar a few lines later, once the field exists.
        //
        // On macOS the Edit ▸ Find menu item owns this chord and gets here via
        // `MenuCommand::FocusSearch` instead; the branch is kept for platforms
        // with no native menu bar.
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
            self.focus_search = true;
        }

        // Cmd/Ctrl+R reloads the table from the catalog. This used to be a
        // toolbar button, but it's a rare manual escape hatch (jobs reload on
        // their own), so it lives as a shortcut instead of taking up chrome.
        // Ignored while a job runs, which is when the old button was disabled.
        //
        // On macOS the Library ▸ Reload menu item owns this chord and gets there
        // first, so this branch only fires off-macOS. Kept rather than gated so
        // the shortcut still exists on platforms with no native menu bar.
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::R))
            && !self.is_busy()
        {
            self.reload();
            self.recount_missing();
        }

        // Drive the snippet-preview engine: pick up finished decodes, notice when
        // a clip ends, and keep animating the button while audio is active.
        if let Some(a) = &mut self.audio {
            a.poll();
            if let Some(err) = a.last_error.take() {
                self.status = err;
            }
            if a.is_active() {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }

        // Space bar = play/pause. Toggle the loaded track if one is in the bar;
        // otherwise start the selected row. Skipped while a text field has focus so
        // typing a space in the filter/edit fields doesn't hijack playback.
        if !crate::ui::field::wants_keyboard_input(ctx)
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Space))
        {
            self.toggle_play_pause();
        }

        // ← → and A D nudge the playhead of whatever is loaded, video or
        // file, by a few seconds each press. Same text-field gate as the
        // space bar; the modifier-free check also leaves ⌘A alone. On the
        // vinyl view with nothing drawn over it the arrows and WASD walk
        // the records instead (see `shelf_keys`).
        if !crate::ui::field::wants_keyboard_input(ctx) && !self.shelf_keys(ctx) {
            let (back, fwd) = ctx.input_mut(|i| {
                (
                    i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft)
                        | i.consume_key(egui::Modifiers::NONE, egui::Key::A),
                    i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight)
                        | i.consume_key(egui::Modifiers::NONE, egui::Key::D),
                )
            });
            if back != fwd {
                let step = crate::playback::NUDGE_SECS;
                self.nudge_playhead(if fwd { step } else { -step });
            }
        }

        // Menu-bar commands. Each arm runs the same code the in-app shortcut
        // runs, so the menu is a second door onto one implementation rather
        // than a parallel one. Drained once per frame; see `macos_menu`.
        if let Some(cmd) = macos_menu::take_command() {
            match cmd {
                macos_menu::MenuCommand::Reload => {
                    if !self.is_busy() {
                        self.reload();
                        self.recount_missing();
                    }
                }
                macos_menu::MenuCommand::Settings => {
                    self.token_input = self.config.discogs_token.clone();
                    self.settings_open = true;
                }
                // The menu claims ⌘A before any field sees it; a focused
                // field gets the chord back so it keeps its in-field
                // "select all text" meaning (the same split as the ⌘A
                // handler above), and the rows select otherwise.
                macos_menu::MenuCommand::SelectAll => {
                    if crate::ui::field::wants_keyboard_input(ctx) {
                        ctx.input_mut(|i| {
                            i.events.push(egui::Event::Key {
                                key: egui::Key::A,
                                physical_key: None,
                                pressed: true,
                                repeat: false,
                                modifiers: egui::Modifiers::COMMAND,
                            })
                        });
                    } else {
                        self.select_all_visible();
                    }
                }
                macos_menu::MenuCommand::ClearFilters => self.clear_all_filters(),
                // Re-injected as the OS copy event the table already listens
                // for, so the menu and ⌘C land in the identical handler (which
                // also decides between selection and primary row).
                macos_menu::MenuCommand::Copy => {
                    ctx.input_mut(|i| i.events.push(egui::Event::Copy));
                }
                macos_menu::MenuCommand::AddFolder => {
                    self.open_panel(pick::Panel::Folder, pick::Then::ScanFolder);
                }
                macos_menu::MenuCommand::PlayPause => self.toggle_play_pause(),
                macos_menu::MenuCommand::FocusSearch => self.focus_search = true,
                macos_menu::MenuCommand::BackupCatalog => {
                    let file_name = format!("Ord-catalog-{}.zip", ordnung_core::backup::stamp());
                    self.open_panel(pick::Panel::Save { file_name }, pick::Then::BackupCatalog);
                }
                macos_menu::MenuCommand::RestoreCatalog => {
                    self.open_panel(
                        pick::Panel::Files {
                            name: "Ord catalog backup",
                            exts: &["zip"],
                        },
                        pick::Then::RestoreCatalog,
                    );
                }
                // The selection in visible order, else every track not yet
                // analyzed. Device rows carry synthetic ids and the vinyl
                // views show records, so neither has anything to analyze;
                // analysis has its own lane, so a mid-run call just queues.
                macos_menu::MenuCommand::Analyze => {
                    let catalog_rows = !matches!(
                        self.view,
                        LibraryView::Vinyl | LibraryView::CrateSet(_) | LibraryView::Usb(..)
                    ) || self.tag_table_view();
                    if !catalog_rows {
                        self.status = "Nothing to analyze here".to_string();
                    } else {
                        let ids: Vec<Id> = self
                            .rows
                            .iter()
                            .filter(|r| self.selection.contains(&r.id))
                            .map(|r| r.id)
                            .collect();
                        if ids.is_empty() {
                            self.spawn_analyze(false);
                        } else {
                            self.spawn_analyze_ids(ids, false);
                        }
                    }
                }
            }
        }

        // Attach any resolved now-playing cover to the OS panel, ignoring results
        // for a track the user has since moved on from.
        while let Ok((id, url)) = self.media_cover_rx.try_recv() {
            if let Some(a) = &mut self.audio {
                if a.current() == Some(id) {
                    a.set_now_playing_cover(url);
                }
            }
        }

        // The search box's debounce: it only rebuilds the suggestion list, so
        // it never touches the rows on screen.
        if let Some(at) = self.search_apply_at {
            let now = std::time::Instant::now();
            if now >= at {
                self.search_apply_at = None;
                self.refresh_search_hits();
            } else {
                ctx.request_repaint_after(at - now);
            }
        }
        // The Discogs lookup's own, much longer debounce. Separate from the
        // local one above because this one spends a rate-limited network
        // request, so it waits for a real pause in typing rather than a gap
        // between keystrokes.
        if let Some(at) = self.record_apply_at {
            let now = std::time::Instant::now();
            if now >= at {
                self.record_apply_at = None;
                self.start_record_search();
            } else {
                ctx.request_repaint_after(at - now);
            }
        }

        // Attach the off-thread hi-res zoom envelope to the now-playing track,
        // dropping results for a track the user has since moved on from.
        while let Ok((id, hires)) = self.hires_rx.try_recv() {
            if let Some(n) = self.now_playing.as_mut() {
                if n.id == id {
                    // A recompute triggered by new crossover frequencies (Settings →
                    // Frequency bands, or a loaded preset) yields a *different*
                    // envelope of the *same* length for the same track — which the
                    // smoothing cache's key can't distinguish from the one it already
                    // holds. Drop it here, where every hi-res result lands, rather
                    // than at each of the settings paths that clears `hires_bands`.
                    crate::player::clear_smooth_cache();
                    n.hires_bands = Some(Arc::new(hires));
                }
            }
        }

        // Pick up the startup update check's verdict (once). A hit populates the
        // banner below; `None` (up to date or check failed) leaves it hidden.
        if let Some(rx) = &self.update_rx {
            if let Ok(found) = rx.try_recv() {
                self.update_available = found;
                self.update_rx = None;
            }
        }

        // The managed ffmpeg download: progress on the status line while it
        // runs, one line when it lands or fails (Settings → Conversion has
        // the retry).
        if let Some(rx) = &self.tools_rx {
            let msgs: Vec<ToolMsg> = rx.try_iter().collect();
            for msg in msgs {
                match msg {
                    ToolMsg::Progress(read, total) => {
                        self.ffmpeg_state = FfmpegState::Downloading { read, total };
                        self.status = if total > 0 {
                            format!(
                                "Setting up the audio converter… {} of {} MB",
                                read >> 20,
                                total >> 20
                            )
                        } else {
                            format!("Setting up the audio converter… {} MB", read >> 20)
                        };
                    }
                    ToolMsg::Done(version) => {
                        self.status = format!("Audio converter ready (ffmpeg {version}).");
                        self.ffmpeg_state = FfmpegState::Ready(version);
                        self.tools_rx = None;
                    }
                    ToolMsg::Failed(e) => {
                        self.status = format!(
                            "Couldn't download the audio converter ({e}). Retry in Settings → Conversion."
                        );
                        self.ffmpeg_state = FfmpegState::Failed(e);
                        self.tools_rx = None;
                    }
                }
            }
        }

        // Vertical padding is stated once, in the frame, rather than as
        // `add_space` before and after the row. Trailing `item_spacing.y` is
        // appended *after* a widget but never before one, so a leading and
        // trailing spacer of the same size do not produce equal margins — the
        // bottom gap silently inherits an extra `item_spacing.y`. A symmetric
        // frame margin has no such asymmetry, and puts the button row on the
        // 8-pt grid with equal optical weight above and below.
        // Fullscreen hides the traffic lights and lays the title bar out
        // afresh; the row gives their room back and leaves the bar alone.
        let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        egui::TopBottomPanel::top("toolbar")
            .frame(
                egui::Frame::side_top_panel(&ctx.style())
                    .inner_margin(egui::Margin::symmetric(space::S4, crate::ui::tokens::density::get().bar_pad())),
            )
            .show(ctx, |ui| {
                // This row is the window's title bar (`main.rs` folds the
                // native one into the content): bare space on it moves the
                // window, a double-click zooms it. Registered before the
                // controls, so a press on any of them wins (egui takes the
                // last widget placed on a spot as the top one).
                let grab = ui.interact(
                    ui.max_rect().expand(space::S4),
                    egui::Id::new("toolbar_grab"),
                    egui::Sense::click_and_drag(),
                );
                // egui lets a drag fall through a click-only widget to the
                // drag widget beneath it (a button in a scroll area), so a
                // press that began on a control is not a grab of the bar.
                let on_bare_bar = || {
                    let Some(press) = ctx.input(|i| i.pointer.press_origin()) else {
                        return false;
                    };
                    ctx.viewport(|v| {
                        v.prev_pass.widgets.get_layer(grab.layer_id).all(|w| {
                            w.id == grab.id || !w.sense.click || !w.interact_rect.contains(press)
                        })
                    })
                };
                // `StartDrag` is one shot, and winit hands AppKit whatever
                // event is current: a repaint driven by a job or the player
                // can make that a non-mouse event, which drops the request.
                // So it goes out on every dragged frame until the window has
                // left where the drag began.
                let origin = ctx.input(|i| i.viewport().outer_rect.map(|r| r.min));
                let from_id = grab.id.with("from");
                if grab.drag_started_by(egui::PointerButton::Primary) && on_bare_bar() {
                    ctx.data_mut(|d| d.insert_temp(from_id, origin));
                }
                if grab.dragged_by(egui::PointerButton::Primary) {
                    if ctx.data(|d| d.get_temp(from_id)) == Some(origin) {
                        ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                    }
                } else {
                    ctx.data_mut(|d| d.remove_temp::<Option<egui::Pos2>>(from_id));
                }
                if grab.double_clicked() {
                    let zoomed = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                    if let Some(cmd) = crate::macos_window::title_bar_double_click(zoomed) {
                        ctx.send_viewport_cmd(cmd);
                    }
                }
                // A row of controls around the search field: every button on
                // it takes the field's height (see `ui::control_row`).
                ui.horizontal(|ui| crate::ui::control_row(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = crate::ui::tokens::density::get().bar_gap();
                    // The window's horizontal center, captured before any group
                    // lays out: the search field anchors to it further down, so
                    // it sits in the same spot whichever view is showing.
                    let toolbar_center_x = ui.max_rect().center().x;
                    let busy = self.is_busy();
                    // The traffic lights float over the row's left end: start
                    // past them.
                    if !fullscreen {
                        let lights_w = TRAFFIC_LIGHTS_W / ctx.zoom_factor();
                        ui.add_space((lights_w - ui.max_rect().left()).max(0.0));
                    }
                    // "Add songs…" opens a small menu: pick individual files, or a
                    // whole folder. Both import into the catalog; source files are
                    // never moved or modified, and unchanged files are skipped on a
                    // re-add (same size + mtime), so it's never a full re-read.
                    // Primary action: an accent fill marks it as the toolbar's
                    // main entry point (it's the only action that grows the library).
                    // The fill is the frame; the theme's grey outline
                    // around it only dulled the accent's edge.
                    // It stays on every view, the vinyl side included: adding
                    // to the library is never about the rows on screen, and a
                    // collector browsing records shouldn't have to switch back
                    // to Library to bring a new rip in.
                    ui.add_enabled_ui(!busy, |ui| {
                        let add_btn = egui::Button::new(
                            egui::RichText::new("Add").color(egui::Color32::WHITE),
                        )
                        .fill(crate::ui::tokens::color::nav_accent())
                        .stroke(egui::Stroke::NONE);
                        let add = crate::ui::menu::custom_menu_button(ui, add_btn, |ui| {
                            if ui
                                .button(crate::ui::icon_text(
                                    named(icons::FILE_AUDIO),
                                    "Choose files…",
                                    font::body(),
                                ))
                                .on_hover_note("Add audio files")
                                .clicked()
                            {
                                self.open_panel(
                                    pick::Panel::Files {
                                        name: "Audio",
                                        exts: &[
                                            "mp3", "flac", "aiff", "aif", "wav", "m4a", "aac",
                                            "ogg",
                                        ],
                                    },
                                    pick::Then::ImportFiles,
                                );
                                ui.close_menu();
                            }
                            if ui
                                .button(crate::ui::icon_text(
                                    named(icons::FOLDER),
                                    "Choose folder…",
                                    font::body(),
                                ))
                                .on_hover_note("Add a folder, subfolders included")
                                .clicked()
                            {
                                self.open_panel(pick::Panel::Folder, pick::Then::ScanFolder);
                                ui.close_menu();
                            }
                        });
                        add.response.on_hover_note(
                            "Add files or a folder to the catalog. Source files are never modified",
                        );
                    });
                    // Add shares the sidebar's column with the lights; the
                    // controls after it start at the content column, half a
                    // gap past the nav's seam, so the bare bar between them
                    // is a grab zone with the seam inside it. A column too
                    // narrow for that (the icon rail, the nav slid away)
                    // just carries on at the normal spacing, as does
                    // fullscreen, where there is no window to move, and a
                    // row the UI zoom has made narrower than the window's
                    // floor, where the room is needed for the controls.
                    if !fullscreen && ctx.screen_rect().width() >= MIN_WINDOW_W {
                        let seam = egui::containers::panel::PanelState::load(
                            ctx,
                            egui::Id::new("library_nav"),
                        )
                        .map_or(0.0, |nav| nav.rect.right());
                        let content_x = seam + ui.spacing().item_spacing.x / 2.0;
                        ui.add_space((content_x - ui.available_rect_before_wrap().left()).max(0.0));
                    }
                    // Every other button in this left group acts on the rows of
                    // the digital library: analysis, conversion, tag writeback,
                    // relocation. The vinyl view shows Discogs records, not
                    // catalog tracks, so the group hides there rather than
                    // offering actions on rows that aren't visible. A crate is
                    // the vinyl side too: songs on records.
                    // A tag showing its tracks is the library table again.
                    if !matches!(self.view, LibraryView::Vinyl | LibraryView::CrateSet(_)) || self.tag_table_view() {
                        // The buttons act on the selection (in visible order).
                        // USB rows have synthetic non-catalog ids, so the
                        // catalog-only actions hide on a device view. Analysis
                        // is in the menu bar (Analysis › Analyze Tracks), not
                        // here.
                        let usb_view = matches!(self.view, LibraryView::Usb(..));
                        ui.add_enabled_ui(!busy, |ui| {
                            // Selection-only actions keep their place and grey
                            // out when nothing is selected, rather than
                            // appearing with the selection and pushing the
                            // row apart on every click.
                            let has_selection = !self.selection.is_empty();
                            // Batch convert: opens a dialog to pick one target
                            // format for every selected track.
                            if !usb_view {
                                if crate::ui::button::button_enabled(ui, has_selection, "Convert…")
                                    .on_hover_note(
                                        "Convert selected tracks to one format, keeping \
                                 metadata and cover.",
                                    )
                                    .clicked()
                                {
                                    let ids: Vec<Id> = self
                                        .rows
                                        .iter()
                                        .filter(|r| self.selection.contains(&r.id))
                                        .map(|r| r.id)
                                        .collect();
                                    let (target, bitrate_kbps, out_dir, in_place) =
                                        convert_defaults(&self.config);
                                    self.batch_convert = Some(BatchConvert {
                                        ids,
                                        target,
                                        bitrate_kbps,
                                        out_dir,
                                        in_place,
                                        error: None,
                                    });
                                }
                            }
                            // When viewing a playlist with a selection, offer to drop those
                            // tracks from it. Only unlinks the playlist membership — the
                            // tracks stay in the catalog (and in any other playlists).
                            if let Some(pid) = self.view.playlist_id() {
                                if crate::ui::button::button_enabled(
                                    ui,
                                    has_selection,
                                    "Remove from playlist",
                                )
                                .on_hover_note(
                                    "Remove the selected tracks from this playlist. They stay in the catalog",
                                )
                                .clicked()
                                {
                                    let ids: Vec<Id> = self
                                        .rows
                                        .iter()
                                        .filter(|r| self.selection.contains(&r.id))
                                        .map(|r| r.id)
                                        .collect();
                                    if let Ok(cat) = Catalog::open(&self.db_path) {
                                        let _ = cat.remove_tracks(pid, &ids);
                                    }
                                    self.reload();
                                }
                            }
                            // Deleting from the catalog lives in the right-click context
                            // menu (per-row), not the toolbar — it's a destructive action
                            // that should be reached deliberately on a selection.
                            // Bulk writeback: only shown when some tracks have catalog
                            // edits not yet written to their files. Mutates source files,
                            // so it's visually distinct and gated behind a confirmation.
                            if self.edited_count > 0 {
                                let btn = egui::Button::new(
                                    egui::RichText::new("⬇ Write edits to files")
                                        .color(egui::Color32::WHITE),
                                )
                                .fill(egui::Color32::from_rgb(70, 110, 70));
                                if ui
                                    .add(btn)
                                    .on_hover_note(format!(
                                        "Write the edited tags of {} into their files",
                                        util::count(self.edited_count as usize, "track")
                                    ))
                                    .clicked()
                                {
                                    self.confirm_bulk_write = true;
                                }
                            }
                            // Relocate: only shown when some tracks' source files are
                            // missing from disk. Pick a folder to search; files matched
                            // by name (and content fingerprint) are repointed in the
                            // catalog. Catalog-only — never moves or modifies files.
                            if self.missing_count > 0 {
                                let btn = egui::Button::new(crate::ui::icon_text(
                                    named(icons::LINK),
                                    "Relocate missing",
                                    font::body(),
                                ))
                                .fill(egui::Color32::from_rgb(150, 90, 40));
                                let labels = &self.missing_labels;
                                let count = self.missing_count;
                                if ui
                                    .add(btn)
                                    .on_hover_note_ui(|ui| {
                                        ui.set_max_width(420.0);
                                        ui.label(
                                            crate::ui::hover::note(format!(
                                                "No file on disk for {}",
                                                util::count(count as usize, "track")
                                            ))
                                            .strong(),
                                        );
                                        ui.separator();
                                        // Cap the list so a huge backlog can't grow the
                                        // tooltip off-screen; note the overflow instead.
                                        const MAX: usize = 20;
                                        for label in labels.iter().take(MAX) {
                                            ui.label(crate::ui::hover::note(label.as_str()));
                                        }
                                        if labels.len() > MAX {
                                            ui.add_space(2.0);
                                            ui.label(
                                                crate::ui::hover::note(format!(
                                                    "…and {} more",
                                                    labels.len() - MAX
                                                ))
                                                .weak(),
                                            );
                                        }
                                        ui.separator();
                                        ui.weak(
                                            "Pick a folder to search; every file found there \
                                     by name (confirmed by content when names collide) \
                                     is repointed in the catalog. Your files are never \
                                     moved or modified.",
                                        );
                                    })
                                    .clicked()
                                {
                                    self.open_panel(pick::Panel::Folder, pick::Then::Relocate);
                                }
                            }
                        });
                        ui.separator();
                    }
                    // Live counts: total visible tracks, plus selection and missing
                    // when they apply, so the toolbar always reflects current state.
                    // The vinyl view has no table rows, so it counts records instead
                    // — filtered by its own search box, the way the grid is.
                    // The vinyl counts are drawn with their shelf marks
                    // rather than as words (see below), so they're carried
                    // separately.
                    let shelf_counts = (self.view == LibraryView::Vinyl).then(|| {
                        let query = self.vinyl_filter.trim().to_lowercase();
                        let n = |recs: &[VinylRecord]| {
                            if query.is_empty() {
                                recs.len()
                            } else {
                                recs.iter()
                                    .filter(|v| crate::views::vinyl_matches(v, &query))
                                    .count()
                            }
                        };
                        (n(&self.vinyl), n(&self.wantlist))
                    });
                    // Built longest-first: a narrow window drops the trailing
                    // parts rather than letting the label run under the search
                    // group (see the fitting below).
                    let (count_forms, count_widest): (Vec<String>, String) = if shelf_counts.is_some() {
                        (Vec::new(), String::new())
                    } else {
                        // The crate's rows are songs, not tracks, and its
                        // table isn't `rows`: counted here through the same
                        // filter its view applies.
                        let mut counts = if self.view == LibraryView::Liked {
                            util::count(self.liked_shown().len(), "song")
                        } else if let LibraryView::CrateSet(id) = self.view {
                            self.crate_count_words(id)
                        } else {
                            // A note mark and the number (drawn below):
                            // "tracks" said nothing the column didn't.
                            self.rows.len().to_string()
                        };
                        // The widest text the readout can show, every slot at
                        // the library's full count: its width is reserved
                        // whatever the readout says, so a selection, a filter
                        // or a view change never moves the controls beside it.
                        let n_max = self
                            .row_sources
                            .library_len()
                            .max(self.rows.len())
                            .max(self.selection.len());
                        let mut widest = format!("{n_max} tracks · {n_max} selected");
                        if self.missing_count > 0 {
                            widest.push_str(&format!(" · {} missing", self.missing_count));
                        }
                        let mut forms = vec![counts.clone()];
                        if !self.selection.is_empty() {
                            counts.push_str(&format!(" · {} selected", self.selection.len()));
                            forms.insert(0, counts.clone());
                        }
                        if self.missing_count > 0 {
                            counts.push_str(&format!(" · {} missing", self.missing_count));
                            forms.insert(0, counts.clone());
                        }
                        (forms, widest)
                    };
                    let note_count =
                        !matches!(self.view, LibraryView::Liked | LibraryView::CrateSet(_));
                    // The icon buttons the search group carries beside the
                    // field, the history arrows and the clipboard mark: their
                    // widths are reserved with the field's floor, so the
                    // counts slot never grows into them.
                    let gap = ui.spacing().item_spacing.x;
                    let icon_button_w = |glyph: &str| {
                        ui.fonts(|f| {
                            f.layout_no_wrap(
                                glyph.to_owned(),
                                font::icon(font::body().size + 2.0),
                                egui::Color32::PLACEHOLDER,
                            )
                            .size()
                            .x
                        }) + 2.0 * ui.spacing().button_padding.x
                    };
                    let arrows_w = 2.0 * (icon_button_w(named(icons::CARET_LEFT)) + gap);
                    let clipboard_w = icon_button_w(named(icons::CLIPBOARD_TEXT)) + gap;
                    // Right-aligned utility group: counts and Settings live away from
                    // the left-edge library actions so the toolbar reads "do work …
                    // status & config". Laying this out right-to-left FIRST reserves
                    // its width, so the left-aligned filter group nested inside
                    // shrinks to fit instead of overdrawing the counts when the
                    // window is narrow. Visual order on the right: counts · Settings.
                    // Reloading the table is a Cmd/Ctrl+R shortcut rather than a
                    // button: it's rarely needed, since every job reloads on finish.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Master volume sits at the very top right, the corner
                        // rekordbox puts its master level in — a global control
                        // that isn't tied to whatever the current view is, so it
                        // stays out of the per-track player bar at the bottom.
                        // The engine is `None` on a machine with no audio output;
                        // showing a dead knob there would be a control that lies.
                        if self.audio.is_some() {
                            if let Some(v) = crate::ui::knob::volume(ui, self.config.volume) {
                                self.config.volume = v;
                                if let Some(a) = &mut self.audio {
                                    a.set_volume(v);
                                }
                                // The knob is the master level, so it rules the
                                // video player too — a record's YouTube tracks
                                // and your own files are the same record, and
                                // one of them ignoring the knob reads as broken.
                                webview::set_volume(v);
                                // Persist on release rather than every drag frame,
                                // so a gesture writes the file once.
                                self.volume_dirty = true;
                            }
                            if self.volume_dirty && !ui.ctx().input(|i| i.pointer.any_down()) {
                                self.volume_dirty = false;
                                let _ = self.config.save();
                            }
                            ui.separator();
                        }
                        // Settings stays reachable even while a job runs.
                        if ui.button(crate::ui::icon_label(icons::GEAR, "Settings")).clicked() {
                            self.token_input = self.config.discogs_token.clone();
                            self.settings_open = true;
                        }
                        ui.separator();
                        match shelf_counts {
                            // Right-to-left, so the wantlist goes first to
                            // land on the right.
                            Some((owned, wanted)) => {
                                crate::ui::icon::shelf_count(ui, VinylList::Wantlist, wanted, self.wantlist.len());
                                ui.label("·");
                                crate::ui::icon::shelf_count(ui, VinylList::Collection, owned, self.vinyl.len());
                            }
                            None => {
                                // Whatever the search group can't give up: the
                                // field at its floor and the separators on
                                // either side of this label. Everything else is
                                // the label's to use, so it shortens (then
                                // truncates) instead of the field drawing over
                                // it in a narrow window.
                                let sep_w = 6.0 + gap;
                                let field_frame = crate::ui::field::margin().sum().x;
                                let reserved = SEARCH_FIELD_MIN_W
                                    + field_frame
                                    + sep_w * 2.0
                                    + arrows_w
                                    + clipboard_w;
                                let room = ui.available_width() - reserved;
                                let width_of = |ui: &egui::Ui, text: &str| {
                                    ui.painter()
                                        .layout_no_wrap(
                                            text.to_owned(),
                                            egui::TextStyle::Body.resolve(ui.style()),
                                            egui::Color32::PLACEHOLDER,
                                        )
                                        .size()
                                        .x
                                };
                                // The track count leads with a note mark. Its
                                // width is reserved in every view, drawn or not,
                                // so the slot is one width across view changes.
                                let note = note_count.then(|| named(icons::MUSIC_NOTE));
                                let note_w = ui
                                    .painter()
                                    .layout_no_wrap(
                                        named(icons::MUSIC_NOTE).to_owned(),
                                        font::icon(font::body().size + 2.0),
                                        egui::Color32::PLACEHOLDER,
                                    )
                                    .size()
                                    .x
                                    + space::S3;
                                let label = |text: &str| -> egui::WidgetText {
                                    match note {
                                        Some(g) => crate::ui::icon_text(g, text, font::body()),
                                        None => text.into(),
                                    }
                                };
                                // The slot is the widest text's (plus the
                                // mark) while the room allows; the text sits
                                // at its left so the count itself never moves
                                // when a part is appended. A window too narrow
                                // for that reserves only what is drawn now,
                                // and the count moves only when rows get
                                // selected or a file goes missing.
                                let drawn_w = count_forms
                                    .iter()
                                    .map(|f| width_of(ui, f))
                                    .fold(0.0, f32::max)
                                    + note_w;
                                let widest_w = drawn_w.max(width_of(ui, &count_widest) + note_w);
                                let w = if widest_w <= room { widest_w } else { drawn_w.min(room) };
                                let drawn_note_w = note.map_or(0.0, |_| note_w);
                                let fitting = count_forms
                                    .iter()
                                    .find(|f| width_of(ui, f) + drawn_note_w <= w)
                                    .or_else(|| count_forms.last());
                                if let Some(text) = fitting.filter(|_| w >= 24.0) {
                                    let (rect, _) = ui.allocate_exact_size(
                                        egui::vec2(w, ui.spacing().interact_size.y),
                                        egui::Sense::hover(),
                                    );
                                    let mut slot = ui.new_child(
                                        egui::UiBuilder::new()
                                            .max_rect(rect)
                                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                                    );
                                    slot.set_clip_rect(rect.intersect(ui.clip_rect()));
                                    slot.add(egui::Label::new(label(text)).truncate());
                                }
                            }
                        }
                        ui.separator();
                        // Tracklist search: paste a mix's tracklist and match
                        // every line to its record. A clipboard mark hard
                        // against the counts' divider, not a tab: a tool you
                        // reach for, not a place you live in. Only the mark,
                        // so a narrow window keeps the search field off it;
                        // the hover note carries the name. A full-height
                        // button like Settings: the compact one was too small
                        // to find.
                        {
                            let n = self.tracklists.len();
                            let resp = crate::ui::button::icon_toggle(
                                ui,
                                named(icons::CLIPBOARD_TEXT),
                                self.tracklist_open,
                            )
                            .on_hover_note(if n == 0 {
                                "Tracklist search: paste a mix tracklist and match every line to its record".to_string()
                            } else {
                                format!("Tracklist search ({n}): paste a mix tracklist and match every line to its record")
                            });
                            if resp.clicked() {
                                self.tracklist_open = !self.tracklist_open;
                                self.tracklist_focus_paste = self.tracklist_open;
                            }
                        }
                        // The filter group fills whatever horizontal space the utility
                        // group left over. Rendered left-to-right inside the reserved
                        // remainder so it can never collide with the counts.
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            // The field's width is its text area: its frame
                            // adds the margin on either side (see
                            // `ui::field::margin()`) and the arrows sit beside
                            // it, and that is what the row has to find room
                            // for. Its floor is the counts slot's to honour
                            // (`SEARCH_FIELD_MIN_W` in that slot's reserve);
                            // the field itself takes what is left, so a row
                            // too narrow for the floor never pushes it over
                            // its neighbours. The arrows yield next, before
                            // the field drops under its floor: a row the UI
                            // zoom has squeezed keeps the field.
                            let field_frame = crate::ui::field::margin().sum().x;
                            let room = ui.available_width() - field_frame;
                            let arrows_w = if room - arrows_w >= SEARCH_FIELD_MIN_W { arrows_w } else { 0.0 };
                            let w = (room - arrows_w).clamp(0.0, 320.0);
                            // Anchor the field to the window's horizontal
                            // center rather than the left edge of whatever
                            // space the other groups left over, so the box
                            // holds one spot across views no matter which
                            // buttons or counts surround it. Only a window too
                            // narrow to fit pushes it off center.
                            let avail = ui.available_rect_before_wrap();
                            let group_w = w + field_frame;
                            let left = (toolbar_center_x - group_w / 2.0).clamp(
                                avail.left(),
                                (avail.right() - group_w).max(avail.left()),
                            );
                            // Back and forward through the views selected,
                            // a browser's arrows, hard against the field's
                            // left so the field keeps its spot.
                            ui.add_space((left - avail.left() - arrows_w).max(0.0));
                            if arrows_w > 0.0 {
                                for (back, glyph, note) in [
                                    (true, icons::CARET_LEFT, "Back"),
                                    (false, icons::CARET_RIGHT, "Forward"),
                                ] {
                                    let can = if back { &self.history_back } else { &self.history_fwd };
                                    let resp = ui
                                        .add_enabled_ui(!can.is_empty(), |ui| {
                                            crate::ui::button::icon_toggle(ui, named(glyph), false)
                                        })
                                        .inner;
                                    if resp.on_hover_note(note).clicked() {
                                        self.history_go(back, ui.ctx());
                                    }
                                }
                            }
                            // A touch squarer than the buttons beside it:
                            // Kai judged the toolbar on 2026-11-06 and kept
                            // the theme's corner for everything but this box.
                            let resp = ui
                                .scope(|ui| {
                                    let ws = &mut ui.visuals_mut().widgets;
                                    for s in [&mut ws.inactive, &mut ws.hovered, &mut ws.active] {
                                        s.rounding =
                                            egui::Rounding::same(crate::ui::tokens::radius::XS);
                                    }
                                    // The long hint only where it fits whole: a
                                    // cut word in the one field every view
                                    // shares reads as a defect. The field's
                                    // text area is `w` or what the row has
                                    // left after the arrows, whichever is less.
                                    let long = "Search songs, records and Discogs";
                                    let long_w = ui
                                        .painter()
                                        .layout_no_wrap(
                                            long.to_owned(),
                                            egui::TextStyle::Body.resolve(ui.style()),
                                            egui::Color32::PLACEHOLDER,
                                        )
                                        .size()
                                        .x;
                                    let text_w = w.min(ui.available_width() - field_frame);
                                    let hint = if text_w < long_w { "Search" } else { long };
                                    ui.add(
                                        crate::ui::field::Field::singleline(&mut self.search_query)
                                            .width(w)
                                            .hint(hint),
                                    )
                                })
                                .inner;
                            // ⌘F (or Edit ▸ Find) asked for this field. Focus
                            // it and select whatever's already typed, so the
                            // chord means "search for something else" as well
                            // as "search" — the same as every other Find box.
                            if std::mem::take(&mut self.focus_search) {
                                crate::ui::field::focus_select_all(ui.ctx(), &resp, &self.search_query);
                                // Bring back the popup the box last showed
                                // over a query that's still there.
                                if !self.search_query.trim().is_empty() {
                                    self.search_popup_open = true;
                                }
                            }
                            if resp.changed() {
                                // Typing only recomputes the dropdown — the table is
                                // left alone until a hit is chosen. Parked behind the
                                // same debounce so a fast typist isn't re-querying
                                // the catalog on every keystroke.
                                self.search_apply_at =
                                    Some(std::time::Instant::now() + SEARCH_DEBOUNCE);
                                // The Discogs lane rides its own, longer
                                // debounce; until it fires the lane keeps
                                // showing the last answer rather than blanking
                                // on every keystroke.
                                self.record_apply_at =
                                    Some(std::time::Instant::now() + RECORD_DEBOUNCE);
                            }
                            // Re-opening on focus lets a user who dismissed the
                            // popup get it back by clicking into the box, without
                            // retyping.
                            if resp.gained_focus() && !self.search_query.trim().is_empty() {
                                self.search_popup_open = true;
                            }
                            self.draw_search_popup(&resp);
                        });
                    });
                }));
            });
        // The traffic lights sit centred on the toolbar row, whatever its
        // height (egui points; AppKit takes native ones, so the UI zoom is
        // applied).
        if !fullscreen {
            if let Some(bar) =
                egui::containers::panel::PanelState::load(ctx, egui::Id::new("toolbar"))
            {
                let native_h = bar.rect.height() * ctx.zoom_factor();
                crate::macos_window::set_titlebar_height(frame, native_h);
            }
        }

        // "New version available" strip, under the toolbar so the traffic
        // lights never sit over it. Shown only while an update is pending;
        // the user can open the download page or dismiss it.
        if let Some(info) = self.update_available.clone() {
            egui::TopBottomPanel::top("update_banner")
                .frame(
                    egui::Frame::none()
                        .fill(crate::ui::tokens::color::nav_accent())
                        .inner_margin(egui::Margin::symmetric(10.0, 6.0)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!("Ord {} is available", info.version))
                                .color(egui::Color32::WHITE)
                                .strong(),
                        );
                        ui.label(
                            egui::RichText::new(format!(
                                "(you have {})",
                                env!("CARGO_PKG_VERSION")
                            ))
                            .color(egui::Color32::from_rgb(220, 230, 245)),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if crate::ui::icon::close_button(ui, "Dismiss until the next launch") {
                                self.update_available = None;
                            }
                            // In-app install when this build can swap itself
                            // (a bundle, and the release ships a DMG); the
                            // browser download otherwise.
                            let can_install = info.dmg_url.is_some()
                                && ordnung_core::update::running_bundle().is_some();
                            if can_install {
                                if ui
                                    .add_enabled(
                                        !self.is_busy(),
                                        egui::Button::new(egui::RichText::new("Update now").strong()),
                                    )
                                    .on_hover_note("Download, install and relaunch")
                                    .clicked()
                                {
                                    self.spawn_update_install(ctx.clone(), info.clone());
                                }
                            } else if ui
                                .button(egui::RichText::new("Download").strong())
                                .on_hover_note("Open the release page in your browser")
                                .clicked()
                            {
                                open_url(&info.url);
                            }
                        });
                    });
                });
        }

        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            let density = crate::ui::tokens::density::get();
            ui.style_mut().override_font_id = density.status_font();
            ui.add_space(density.status_pad());
            let mut do_abort = false;
            let mut abort_analysis = false;
            // Bars and Cancel buttons share one height (see `ui::control_row`),
            // and the row is that tall whether or not a job runs, so the
            // strip never grows and shifts the content above it. The text
            // leads from the left; bars and Cancels gather at the right end,
            // so a job starting never moves the text either.
            ui.horizontal(|ui| crate::ui::control_row(ui, |ui| {
                ui.set_min_height(crate::ui::control_h(ui));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // Analysis runs on its own lane, so it has its own bar and
                    // Cancel beside the job's: stopping one never stops the other.
                    if let Some((done, total)) = self.analysis_progress().filter(|&(_, t)| t > 0) {
                        if ui
                            .button("Cancel")
                            .on_hover_note("Stop analyzing after the tracks already running")
                            .clicked()
                        {
                            abort_analysis = true;
                        }
                        status_progress(ui, done, total, format!("Analyzing {done}/{total}"));
                    }
                    if self.job_cancel.is_some()
                        && ui
                            .button("Cancel")
                            .on_hover_note("Stop after the items already running")
                            .clicked()
                    {
                        do_abort = true;
                    }
                    // Determinate bar when the job reports item counts; otherwise a
                    // plain spinner for work whose length we can't measure.
                    match self.progress {
                        Some((done, total)) if total > 0 => {
                            status_progress(ui, done, total, format!("{done}/{total}"));
                        }
                        _ if self.is_busy() || self.vinyl_edit_running() => {
                            ui.spinner();
                        }
                        _ => {}
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        if let Some(err) = &self.load_error {
                            ui.colored_label(egui::Color32::LIGHT_RED, format!("catalog error: {err}"));
                        } else if !self.status.is_empty() {
                            // A failure reads as a plain sentence; the colour is what
                            // says "this didn't work", not an "error:" prefix.
                            if self.status == self.status_failed {
                                ui.colored_label(egui::Color32::LIGHT_RED, &self.status);
                            } else {
                                ui.label(&self.status);
                            }
                        }
                    });
                });
            }));
            if do_abort {
                if let Some(cancel) = &self.job_cancel {
                    cancel.store(true, Ordering::Relaxed);
                }
                self.status = "Cancelling…".into();
            }
            if abort_analysis {
                self.cancel_analysis();
            }
            ui.add_space(density.status_pad());
        });

        // Spotify-style now-playing bar: artwork, title/artist, play-pause and a
        // draggable scrubber. Sits just above the status bar; only shown while a
        // track is loaded in (or decoding for) the player.
        self.draw_record_bar(ctx);
        self.draw_player(ctx);

        // The inspector is the single surface for per-track detail and tag
        // editing (the convert dialog no longer duplicates name editing), so it
        // is always present rather than behind a toolbar toggle.
        let mut inspector_action: Option<InspectorAction> = None;
        // The drawer slides in and out on the pull tab, and once out its
        // edge snaps between the two layouts in `InspectorDensity` the way
        // the library nav does (see `ui::nav`): a drag to some in-between
        // width only ever produced a cramped, half-truncated panel.
        // Animate the drawer's width instead of snapping it: egui eases this
        // 0→1 over the given duration and repaints until it settles, so the
        // panel slides out and the table reflows with it. Short enough to feel
        // like a direct response to the click rather than a transition.
        // The inspector describes one selected track, which the vinyl view has
        // no concept of — it's a grid of Discogs releases, not catalog rows. So
        // the drawer (and its tab) are digital-only: force it shut there rather
        // than leaving an empty panel with nothing to inspect. The crate of
        // liked songs is rows of songs that mostly aren't tracks, so it has
        // no inspector either.
        let inspector_applies = !matches!(
            self.view,
            LibraryView::Vinyl | LibraryView::Liked | LibraryView::CrateSet(_)
        ) || self.tag_table_view();
        // The slide is for the pull tab. On a view switch the drawer snaps:
        // the new view is laid out once, at its final width, rather than
        // re-flowed every frame of the slide (the vinyl wall went from six
        // columns to eight over the 120 ms, its covers resizing as it went,
        // which read as the records jittering in from the top left). A zero
        // animation time makes egui's incremental step non-finite, and it
        // then stores the target outright, so the slide state is also up
        // to date for the tab's next use.
        let switched = self.inspector_applied != inspector_applies;
        self.inspector_applied = inspector_applies;
        let t = ctx.animate_bool_with_time(
            egui::Id::new("inspector_slide"),
            self.inspector_open && inspector_applies,
            if switched { 0.0 } else { 0.12 },
        );
        // The drawer is a sidebar (see `ui::sidebar`): the window's surface,
        // edge and margins, docked to the right. Its nav state is copied out
        // for the frame, since the body borrows the rest of `self`.
        let mut inspector_nav = self.inspector_nav;
        let shown = crate::ui::sidebar::Sidebar::right("inspector").show(
            ctx,
            &mut inspector_nav,
            t,
            |ui| self.draw_inspector(ui, ctx),
        );
        self.inspector_nav = inspector_nav;
        if shown.committed {
            self.config.inspector_density = crate::inspector::InspectorDensity::ALL[self.inspector_nav.tier];
            let _ = self.config.save();
        }
        let width = shown.width;
        if let Some(inner) = shown.inner {
            inspector_action = inner.inner;
        }
        // Pull tab: a slim half-rounded handle pinned to the inner edge of the
        // drawer, vertically centred over whatever is beside it. It rides along
        // with the panel so the same control both opens and closes it, and the
        // chevron always points the direction the panel will move.
        if inspector_applies {
            self.draw_inspector_tab(ctx, width);
        }
        match inspector_action {
            Some(InspectorAction::EmbedCover(id, path)) => self.embed_cover_into_file(id, path),
            Some(InspectorAction::SaveToCatalog(id)) => self.save_tags(id, None),
            Some(InspectorAction::WriteToFile(id, path)) => self.save_tags(id, Some(path)),
            Some(InspectorAction::ViewRelease(id)) => self.open_track_release_sheet(id, ctx),
            Some(InspectorAction::Like(spec)) => self.toggle_like(spec),
            Some(InspectorAction::SetTag(tag, on, spec)) => self.set_tag(tag, on, vec![spec]),
            None => {}
        }

        // Left sidebar: "Library" (the whole catalog) plus the playlist/folder
        // tree. Plain-field state (`view`, `renaming`) is edited in place; catalog
        // mutations are raised as a `SidebarAction` and applied after the panel so
        // nothing borrows `self` while the tree renders. A view change triggers a
        // reload so the table follows the sidebar.
        let prev_view = self.view.clone();
        let mut sidebar_action: Option<SidebarAction> = None;
        // The sidebar is a nav (see `ui::nav`): it snaps between the designed
        // layouts in `NavDensity` rather than resizing freely, and the layout
        // is frozen for the whole of an edge drag, the tier applied once, on
        // release. Its nav state is copied out for the frame, since the body
        // borrows the rest of `self`.
        let mut nav_state = self.nav;
        // Naming a playlist needs a text field, and the rail has no room for
        // one — a new playlist created there would open an editor you cannot
        // read or type into. So a rename temporarily promotes the sidebar out
        // of the rail; it drops back the moment the edit resolves. The stored
        // tier is untouched, so this borrows the width rather than changing the
        // user's choice.
        let mut density = NavDensity::ALL[nav_state.tier];
        if self.renaming.is_some() && density.icons_only() {
            density = NavDensity::Narrow;
        }
        let nav_panel = crate::ui::nav::Nav::left("library_nav", &mut nav_state)
            .shown(density as usize)
            .show(ctx, |panel| panel, |ui| {
                // The nav's scroll bars stay hairlines under the pointer too.
                // egui's floating bar grows to `bar_width` on hover and paints
                // over the content, which in the rail cut the tiles' right
                // edges off; at the width of a hairline it sits in the gutter.
                {
                    let scroll = &mut ui.spacing_mut().scroll;
                    scroll.bar_width = 4.0;
                    scroll.floating_width = 3.0;
                    scroll.bar_inner_margin = 2.0;
                    scroll.bar_outer_margin = 0.0;
                }
                // Which lists are folded shut (see `Config::nav_collapsed`);
                // the rail has no captions to fold, so it shows every list.
                let collapsed = self.config.nav_collapsed.clone();
                let open = move |key: &str| density.icons_only() || !collapsed.iter().any(|c| c == key);
                /// The shortest the dragged crate list gets: about two rows.
                const MIN_CRATES: f32 = 48.0;

                // Header for a section: the small-caps caption every panel in
                // the app uses (see `sidebar::section_caption`).
                let section_caption = |ui: &mut egui::Ui, text: &str| {
                    // An all-caps caption has no legible short form, so the
                    // icon tier drops it entirely and lets the spacing do the
                    // grouping.
                    if density.icons_only() {
                        return;
                    }
                    crate::sidebar::section_caption(ui, text);
                };

                // Which library leads the sidebar. A vinyl-first collector puts
                // the shelf on top and the digital catalog underneath it; the
                // default keeps the digital catalog as the home base.
                let nav_primary = self.config.nav_primary;
                // Copied out so the section closures below don't borrow `self`
                // while the panel is drawing (`view` is threaded in explicitly).
                let recent_count = self.recent_count;
                // Whether the Recent tab currently has anything on screen.
                // Guards the empty-view eviction below.
                let rows_empty = self.rows.is_empty();
                // Library health only earns sidebar space when something is
                // actually wrong; the tab under "Library" appears with the
                // first missing file and vanishes once the catalog is clean.
                let missing_count = self.missing_count;
                let liked_count = self.liked.len();
                // Mounted removable volumes, copied out for the same reason as
                // the counts above: the source tabs and the USB group render
                // inside closures that must not borrow `self`.
                let usb_volumes = self.usb_volumes.clone();
                let usb_loaded_for = self.usb_loaded_for.clone();
                let usb_has_playlists = !self.usb_playlists.is_empty();
                let stick_lists = self.usb_playlists.clone();

                // The digital-library group: the "Library" / "New" tile pair
                // (the PLAYLISTS caption and the tree itself scroll in the
                // middle panel below; the rail's "+" tile stays here). Drawn
                // wherever `nav_primary` puts it, so the same code serves both
                // the top slot and the vinyl-first layout.
                let draw_digital_group =
                    |ui: &mut egui::Ui,
                     view: &mut LibraryView,
                     sidebar_action: &mut Option<SidebarAction>| {
                        // "Library" is the home base, the filled tile. Fresh
                        // imports are a row under it, present only while
                        // something was added within the last day: a subset
                        // of the catalog, so an empty view leaves no row.
                        const RECENT_NOTE: &str =
                            "Tracks added in the last day. They drop off after that.";
                        // The view has no permanent row, so an empty one
                        // must not leave the user parked on a view they
                        // can't navigate back to. Only a view that is
                        // empty *on screen* ejects, so a row never vanishes
                        // from under the cursor before the next reload.
                        if recent_count == 0 && *view == LibraryView::RecentlyAdded && rows_empty {
                            *view = LibraryView::Library;
                        }
                        let tile = source_tile(
                            ui,
                            density,
                            SourceMark::Painted(crate::ui::icon::library),
                            "Library",
                            *view == LibraryView::Library,
                        );
                        if crate::sidebar::nav_note(tile, density, "Every track in the catalog").clicked() {
                            *view = LibraryView::Library;
                        }
                        // The rows under the tile are playlist rows: the same
                        // shape, mark and count lane as the tree below, so the
                        // group reads as one list. The rail's note already
                        // names a row; a sentence rides only where the row
                        // shows its name.
                        if recent_count > 0 {
                            crate::sidebar::playlist_row_gap(ui);
                            let mut recent = playlist_row(
                                ui,
                                density,
                                "Recently added",
                                RowMark::plain(icons::SPARKLE),
                                *view == LibraryView::RecentlyAdded,
                                recent_count as usize,
                            );
                            if !density.icons_only() {
                                recent = recent.on_hover_note(RECENT_NOTE);
                            }
                            if recent.clicked() {
                                *view = LibraryView::RecentlyAdded;
                            }
                        }
                        // A slim strip under the tile pair, shown only when the
                        // catalog has something wrong with it: files the catalog
                        // points at that are no longer on disk. Clicking it opens
                        // the Library Health window (Duplicates / Missing tabs).
                        // A clean catalog gets no row at all.
                        if missing_count > 0 {
                            crate::sidebar::playlist_row_gap(ui);
                            let mut health = playlist_row(
                                ui,
                                density,
                                "Missing",
                                RowMark {
                                    glyph: named(icons::WARNING),
                                    tint: Some(color::ORANGE),
                                },
                                *view == LibraryView::Duplicates || *view == LibraryView::Missing,
                                missing_count as usize,
                            );
                            if !density.icons_only() {
                                health = health.on_hover_note("Library health: missing files and duplicate copies");
                            }
                            if health.clicked() {
                                *sidebar_action = Some(SidebarAction::OpenHealth);
                            }
                        }
                        // The crate of liked songs, a slim row under the tile
                        // while there's something in it: the songs liked on
                        // records, tracklists and the radio. An emptied crate
                        // leaves no row, and
                        // ejects the view so the user isn't parked on nothing.
                        if liked_count == 0 && *view == LibraryView::Liked {
                            *view = LibraryView::Library;
                        }
                        if liked_count > 0 {
                            crate::sidebar::playlist_row_gap(ui);
                            let mut liked = playlist_row(
                                ui,
                                density,
                                "Liked",
                                RowMark::plain(icons::HEART),
                                *view == LibraryView::Liked,
                                liked_count,
                            );
                            if !density.icons_only() {
                                liked = liked.on_hover_note("Songs you liked on records, tracklists and the radio");
                            }
                            if liked.clicked() {
                                *view = LibraryView::Liked;
                            }
                        }
                        if density.icons_only() {
                            // The rail's "+" tile needs the air; a caption
                            // row carries its own.
                            ui.add_space(space::S3);
                            // In the rail the caption is gone, so the "+"
                            // takes the rail's column, as a flat row.
                            if crate::sidebar::rail_add_tile(ui)
                                .on_hover_note_beside("New playlist")
                                .clicked()
                            {
                                *sidebar_action = Some(SidebarAction::NewPlaylist(None));
                            }
                            ui.add_space(6.0);
                        } else {
                            // A panel drops its trailing spacing: a zero-height
                            // allocation keeps the gap under the row, so the
                            // PLAYLISTS caption pinned at this edge in the panel
                            // below keeps its air and the caption it pushes out
                            // never slides under "Liked".
                            ui.allocate_space(egui::Vec2::ZERO);
                        }
                    };

                // The library group as the sidebar actually shows it. With a
                // removable volume mounted, a slim source-tab strip (Library |
                // each stick — the vinyl view's Collection/Wantlist shape, a
                // step smaller) sits where the library begins, and the group
                // below follows the active tab: the catalog's tiles and
                // playlist header, or the stick's tile and its rekordbox
                // playlist header. The playlist tree in the middle panel
                // follows the same switch, so a tab flips the whole lower
                // sidebar between the two sources. No stick mounted means no
                // strip, and the digital group draws alone exactly as before.
                // The rail tier has no room for text tabs; it keeps its
                // DEVICES tiles in the pinned bottom section instead.
                let draw_library_group =
                    |ui: &mut egui::Ui,
                     view: &mut LibraryView,
                     sidebar_action: &mut Option<SidebarAction>| {
                        if !usb_volumes.is_empty() && !density.icons_only() {
                            let active_vol = match view {
                                LibraryView::Usb(v, _) => Some(v.clone()),
                                _ => None,
                            };
                            let tabs = crate::sidebar::source_tabs(
                                ui,
                                &usb_volumes,
                                active_vol.as_deref(),
                                usb_loaded_for.as_deref().map(|p| (p, stick_lists.as_slice())),
                                sidebar_action,
                            );
                            if let Some(target) = tabs.clicked {
                                *view = match target {
                                    None => LibraryView::Library,
                                    Some(p) => LibraryView::Usb(p, None),
                                };
                            }
                            if let Some(ids) = tabs.dropped {
                                *sidebar_action = Some(SidebarAction::ImportUsbTracks(ids));
                            }
                            if let Some(vol) = tabs.eject {
                                *sidebar_action = Some(SidebarAction::EjectUsb(vol));
                            }
                            if let Some((vol, ids, pl)) = tabs.dropped_tracks {
                                *sidebar_action = Some(SidebarAction::ExportTracks(ids, vol, pl));
                            }
                            ui.add_space(8.0);
                        }
                        // Re-read the view so a tab click switches the group in
                        // the same frame rather than one frame late.
                        let active = match view {
                            LibraryView::Usb(v, _) => {
                                usb_volumes.iter().find(|u| &u.path == v).cloned()
                            }
                            _ => None,
                        };
                        match active {
                            Some(v) => {
                                // The same "Library" tile the catalog side
                                // has, meaning the whole device — the tab
                                // strip already names the stick, so naming it
                                // again here would just be a second button
                                // for the same thing.
                                if source_tile(
                                    ui,
                                    density,
                                    SourceMark::Painted(crate::ui::icon::library),
                                    "Library",
                                    *view == LibraryView::Usb(v.path.clone(), None),
                                )
                                .on_hover_note(if v.is_rekordbox_export {
                                    "Everything on this USB. Files are browsed in \
                                     place, never copied or changed."
                                } else {
                                    "Everything on this volume. Files are browsed in \
                                     place, never copied or changed."
                                })
                                .clicked()
                                {
                                    *view = LibraryView::Usb(v.path.clone(), None);
                                }
                                // How full the stick is, as a line flush
                                // under the tile; the mark at its end says
                                // the numbers.
                                match v.space.filter(|(_, t)| *t > 0) {
                                    Some((free, total)) => {
                                        crate::sidebar::capacity_line(ui, total.saturating_sub(free), total)
                                    }
                                    None => ui.add_space(space::S3),
                                }
                                // Header for the stick's rekordbox tree (drawn
                                // in the scrolling middle panel). On a
                                // rekordbox export the "+" creates a playlist
                                // directly on the device — shown even before
                                // the first playlist exists, since that's
                                // exactly when you'd want one; a plain volume
                                // has no export database to write to, so it
                                // gets no header at all unless a tree was
                                // somehow read.
                                if usb_loaded_for.as_deref() == Some(v.path.as_path())
                                    && (usb_has_playlists || v.is_rekordbox_export)
                                    && !density.icons_only()
                                {
                                    if v.is_rekordbox_export {
                                        if crate::sidebar::list_header(
                                            ui,
                                            "Playlists",
                                            "New playlist, written to this device",
                                        ) {
                                            *sidebar_action =
                                                Some(SidebarAction::NewUsbPlaylist(0));
                                        }
                                    } else {
                                        section_caption(ui, "Playlists");
                                    }
                                }
                            }
                            None => draw_digital_group(ui, view, sidebar_action),
                        }
                    };

                // The vinyl tile. Like the digital group, it's drawn from one
                // place into whichever slot `nav_primary` assigns it — big and
                // leading when vinyl is primary, a compact pinned row otherwise.
                let crate_sets = self.crate_sets.clone();
                let vinyl_tab = self.vinyl_tab;
                // The crate list's height is what the divider between the two
                // libraries moves. Held back on a short window so the dragged
                // height never swallows the playlists.
                let max_crates = (ui.max_rect().height() - 320.0).max(MIN_CRATES);
                let crates_height = self.config.nav_crates_height.map(|h| h.min(max_crates));
                let drawn_crates = std::cell::Cell::new(0.0);
                // The divider, and which way a drag grows the crates.
                let resizable = !density.icons_only() && open("crates");
                let mut divider = None;
                let draw_vinyl_tile = |ui: &mut egui::Ui,
                                       view: &mut LibraryView,
                                       lead: bool,
                                       sidebar_action: &mut Option<SidebarAction>,
                                       renaming: &mut Option<Renaming>| {
                    // The vinyl shelf is a top-level library whether or not it
                    // leads the sidebar, so it is the same tile as "Library"
                    // in either slot. Just "Vinyl", at every tier and with no
                    // count: the shelf is a place you go, not a number you
                    // track.
                    let rail = density.icons_only();
                    let on_vinyl = *view == LibraryView::Vinyl;
                    let tile = source_tile(
                        ui,
                        density,
                        SourceMark::Glyph(named(icons::VINYL)),
                        "Vinyl",
                        // Lit for the vinyl view; at the captioned tier a
                        // shelf lights its own pill in the tile instead.
                        on_vinyl && (rail || !matches!(vinyl_tab, VinylTab::Shelf(_))),
                    );
                    let tile_clicked = tile.clicked();
                    if rail {
                        // The rail has no room for the shelves beside the
                        // glyph: a click goes to the collection, and the
                        // places under Vinyl hang beside the tile on hover.
                        let mut pick = tile_clicked.then_some(VinylTab::Shelf(VinylList::Collection));
                        tile.on_hover_note_ui_beside(|ui| {
                            ui.set_max_width(150.0);
                            crate::ui::menu::embedded(ui, |m| {
                                // The rail shows the glyph alone, so the
                                // menu names the tile it hangs off.
                                m.header("Vinyl");
                                for (tab, label) in [
                                    (VinylTab::Shelf(VinylList::Collection), "Collection"),
                                    (VinylTab::Shelf(VinylList::Wantlist), "Wantlist"),
                                    (VinylTab::Sellers, "Market"),
                                ] {
                                    let on = on_vinyl && vinyl_tab == tab;
                                    // The shelves wear the marks their
                                    // pills do in the captioned tile.
                                    let mark = |p: &egui::Painter, c: egui::Pos2, ink: egui::Color32| match tab {
                                        VinylTab::Shelf(list) => {
                                            crate::ui::icon::shelf(p, c, crate::ui::icon::SHELF_R, ink, on, list)
                                        }
                                        _ => {
                                            p.text(
                                                c,
                                                egui::Align2::CENTER_CENTER,
                                                named(icons::STOREFRONT),
                                                font::icon(font::body().size + 2.0),
                                                ink,
                                            );
                                        }
                                    };
                                    if m.place(on, label, mark) {
                                        pick = Some(tab);
                                    }
                                }
                            });
                        });
                        if let Some(tab) = pick {
                            *sidebar_action = Some(SidebarAction::OpenVinylTab(tab));
                        }
                    } else {
                        let tile = tile.on_hover_note("Your Discogs vinyl collection");
                        // The two shelves inside the tile.
                        let current = match (on_vinyl, vinyl_tab) {
                            (true, VinylTab::Shelf(list)) => Some(list),
                            _ => None,
                        };
                        if let Some(list) = crate::sidebar::nav_tile_shelves(ui, tile.rect, current) {
                            // The tile underneath reports the same click.
                            *sidebar_action = Some(SidebarAction::OpenVinylTab(VinylTab::Shelf(list)));
                        } else if tile_clicked {
                            *view = LibraryView::Vinyl;
                        }
                    }
                    // The crates, under the shelf the way the playlists sit
                    // under the library: a caption with its +, then a row per
                    // crate. Capped in height so a long list of crates
                    // never squeezes the playlist tree out.
                    if density.icons_only() {
                        ui.add_space(space::S3);
                        if crate::sidebar::rail_add_tile(ui)
                            .on_hover_note_beside("New crate")
                            .clicked()
                        {
                            *sidebar_action = Some(SidebarAction::NewCrateSet(CrateKind::Crate));
                        }
                        ui.add_space(6.0);
                    } else {
                        let h = crate::sidebar::list_header_folding(
                            ui,
                            "Crates",
                            "New crate: a set of songs on records to bring to a gig",
                            open("crates"),
                        );
                        if h.add {
                            *sidebar_action = Some(SidebarAction::NewCrateSet(CrateKind::Crate));
                        }
                        if h.toggle {
                            *sidebar_action = Some(SidebarAction::ToggleSection("crates"));
                        }
                    }
                    let any = crate_sets.iter().any(|c| c.kind == CrateKind::Crate);
                    if open("crates") && (any || crates_height.is_some()) {
                        let mut list = |ui: &mut egui::Ui| {
                            let out = egui::ScrollArea::vertical()
                                .id_salt("nav_crates_scroll")
                                .max_height(crates_height.unwrap_or(if lead { 260.0 } else { 180.0 }))
                                .min_scrolled_height(MIN_CRATES)
                                .auto_shrink([false, crates_height.is_none()])
                                .show(ui, |ui| {
                                    crate::sidebar::draw_crate_rows(
                                        ui,
                                        density,
                                        &crate_sets,
                                        CrateKind::Crate,
                                        view,
                                        renaming,
                                        sidebar_action,
                                    );
                                });
                            crate::sidebar::scroll_fades(ui, &out, out.inner_rect.top());
                            // The rows as shown: `inner_rect` is the room offered.
                            drawn_crates.set(out.content_size.y.min(out.inner_rect.height()));
                        };
                        match crates_height {
                            // Asked for outright: a panel only offers last
                            // frame's height, which would stop it growing.
                            Some(h) => {
                                ui.allocate_ui(egui::vec2(ui.available_width(), h), list);
                            }
                            None => list(ui),
                        }
                    }
                };

                // ── Leading section (top) ─────────────────────────────────────
                // Whichever library the user leads with sits here: the digital
                // catalog (default) or the vinyl shelf. When vinyl leads, the
                // digital group follows under its own caption so the playlist
                // tree below it still reads as belonging to the catalog.
                egui::TopBottomPanel::top("nav_library")
                    .frame(egui::Frame::none())
                    .show_separator_line(false)
                    .show_inside(ui, |ui| {
                        ui.add_space(8.0);
                        match nav_primary {
                            NavPrimary::Digital => {
                                draw_library_group(ui, &mut self.view, &mut sidebar_action);
                            }
                            NavPrimary::Vinyl => {
                                draw_vinyl_tile(ui, &mut self.view, true, &mut sidebar_action, &mut self.renaming);
                                // One hairline parts the two libraries;
                                // within a library, space alone parts lists.
                                if resizable {
                                    divider = Some((crate::ui::sidebar::divider(ui, true), 1.0));
                                } else {
                                    ui.add_space(space::S2);
                                    crate::ui::sidebar::rule(ui);
                                    ui.add_space(space::S2);
                                }
                                draw_library_group(ui, &mut self.view, &mut sidebar_action);
                            }
                        }
                    });

                // ── Pinned bottom views (no captions) ─────────────────────────
                // External sources — mounted USB devices and the Discogs vinyl
                // collection — separated from the playlist tree by spacing
                // rather than a rule or a text header. Library health isn't here: it
                // only surfaces as a small tab under "Library", and only when
                // the catalog actually has something wrong with it.
                egui::TopBottomPanel::bottom("nav_collections")
                    .frame(egui::Frame::none())
                    .show_separator_line(false)
                    .show_inside(ui, |ui| {
                        if resizable && nav_primary == NavPrimary::Digital {
                            ui.add_space(space::S5 - space::S4);
                            divider = Some((crate::ui::sidebar::divider(ui, false), -1.0));
                        } else {
                            ui.add_space(space::S5);
                        }
                        // ── Devices (rail tier only) ──
                        // At the captioned tier, mounted volumes live in the
                        // source-tab strip at the top of the library group;
                        // the rail has no room for text tabs, so it keeps a
                        // tile per volume here instead. Plug a stick in and it
                        // appears, pull it and it's gone (kept live by
                        // `poll_usb`). The device's playlist tree renders in
                        // the scrolling middle panel while its view is active,
                        // same as the tab tiers.
                        if density.icons_only() && !self.usb_volumes.is_empty() {
                            for v in self.usb_volumes.clone() {
                                let active =
                                    matches!(&self.view, LibraryView::Usb(p, _) if *p == v.path);
                                let resp = crate::sidebar::rail_tile_sized(
                                    ui,
                                    named(icons::EJECT),
                                    active,
                                    true,
                                    crate::sidebar::RAIL_GLYPH,
                                );
                                let resp = crate::sidebar::nav_note(
                                    resp,
                                    density,
                                    if v.is_rekordbox_export {
                                        "Removable volume set up for performance. \
                                         Browse and edit its files directly."
                                    } else {
                                        "Removable volume. Browse and edit its files directly."
                                    },
                                );
                                if resp.clicked() {
                                    self.view = LibraryView::Usb(v.path.clone(), None);
                                }
                                // The rail has no tab to carry the eject
                                // mark, so the tile's menu holds it.
                                crate::sidebar::usb_volume_menu(&resp, &v, &mut sidebar_action);
                                ui.add_space(space::S2);
                            }
                            ui.add_space(space::S4);
                        }
                        // ── Sources ──
                        // Only when the digital library leads; if vinyl is the
                        // primary library its tile lives at the top instead.
                        if nav_primary == NavPrimary::Digital {
                            draw_vinyl_tile(ui, &mut self.view, false, &mut sidebar_action, &mut self.renaming);
                        }
                        ui.add_space(space::S3);
                    });

                // ── Playlist tree (middle, scrolls) ───────────────────────────
                // Follows the active source: the catalog's tree normally, the
                // device's rekordbox tree while a USB view is active — the
                // second half of what the source tabs switch.
                egui::CentralPanel::default()
                    .frame(egui::Frame::none())
                    .show_inside(ui, |ui| {
                        // The panel's top edge: where a list's caption pins
                        // once its rows have scrolled under it.
                        let top = ui.max_rect().top();
                        let out = egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if let LibraryView::Usb(vol, _) = self.view.clone() {
                                    // Only the scanned device has tree data
                                    // (the pdb is read by its scan); until the
                                    // scan lands the tree is simply empty.
                                    if self.usb_loaded_for.as_deref() == Some(vol.as_path()) {
                                        let tracks = self.usb_playlist_tracks.clone();
                                        draw_usb_playlist_nodes(
                                            ui,
                                            density,
                                            &self.usb_playlists.clone(),
                                            &tracks,
                                            0,
                                            &vol,
                                            &mut self.view,
                                            &mut self.renaming,
                                            &mut sidebar_action,
                                        );
                                    }
                                    None
                                } else {
                                    let all = self.playlists.clone();
                                    let volumes = self.usb_volumes.clone();
                                    let mut drop_rects = Vec::new();
                                    let view_before = self.view.clone();
                                    // The PLAYLISTS and TAGS captions, each
                                    // laid out in place and, once its rows
                                    // have scrolled under the panel's top,
                                    // once more pinned there (see
                                    // `sidebar::pin_header`). One closure
                                    // draws both, so a pinned "+" does what
                                    // the one in place does. The rail has no
                                    // captions: its "+" tiles stay put.
                                    let head = |ui: &mut egui::Ui, i: usize, action: &mut Option<SidebarAction>| {
                                        let (caption, tip, key) = match i {
                                            0 => ("Playlists", "New playlist", "playlists"),
                                            _ => ("Tags", "New tag: a word to mark songs with, like dub or sunrise", "tags"),
                                        };
                                        let h = crate::sidebar::list_header_folding(ui, caption, tip, open(key));
                                        if h.add {
                                            *action = Some(match i {
                                                0 => SidebarAction::NewPlaylist(None),
                                                _ => SidebarAction::NewCrateSet(CrateKind::Tag),
                                            });
                                        }
                                        if h.toggle {
                                            *action = Some(SidebarAction::ToggleSection(key));
                                        }
                                    };
                                    // A caption allocates its own gap, so the
                                    // item spacing after its scope is taken
                                    // back: the rows start as close under
                                    // "Playlists" as they do under "Crates".
                                    let mut heads = Vec::new();
                                    let mut place = |ui: &mut egui::Ui, i: usize, action: &mut Option<SidebarAction>| {
                                        heads.push(ui.scope(|ui| head(ui, i, action)).response.rect);
                                        ui.add_space(-ui.spacing().item_spacing.y);
                                    };
                                    if !density.icons_only() {
                                        place(ui, 0, &mut sidebar_action);
                                    }
                                    if open("playlists") {
                                        draw_playlist_nodes(
                                            ui,
                                            density,
                                            &all,
                                            None,
                                            &volumes,
                                            &mut self.view,
                                            &mut self.renaming,
                                            &mut sidebar_action,
                                            &mut drop_rects,
                                            &mut self.playlist_selection,
                                        );
                                    }
                                    // The tags, under the playlists: the
                                    // words the user marks songs with, one
                                    // row each in the playlist row's shape.
                                    // A tag is a set of songs like a crate
                                    // (see `crates`), so the rows, the
                                    // rename and the drop target are the
                                    // crate's.
                                    if density.icons_only() {
                                        ui.add_space(space::S3);
                                        if crate::sidebar::rail_add_tile(ui)
                                            .on_hover_note_beside("New tag")
                                            .clicked()
                                        {
                                            sidebar_action = Some(SidebarAction::NewCrateSet(CrateKind::Tag));
                                        }
                                        ui.add_space(6.0);
                                    } else {
                                        place(ui, 1, &mut sidebar_action);
                                    }
                                    if open("tags") {
                                        let crate_sets = self.crate_sets.clone();
                                        crate::sidebar::draw_crate_rows(
                                            ui,
                                            density,
                                            &crate_sets,
                                            CrateKind::Tag,
                                            &mut self.view,
                                            &mut self.renaming,
                                            &mut sidebar_action,
                                        );
                                    }
                                    let pinned = crate::sidebar::pin_header(ui, top, &heads, |ui, i| {
                                        head(ui, i, &mut sidebar_action)
                                    });
                                    if let Some(pinned) = pinned {
                                        // A Finder drop on the pinned caption
                                        // is not a drop on the row under it.
                                        drop_rects.retain(|(_, r)| !r.intersects(pinned));
                                    }
                                    self.playlist_screen_rects = drop_rects;
                                    // Going anywhere but a playlist drops the
                                    // Cmd/Shift pick; a plain playlist click
                                    // already made itself the selection.
                                    if self.view != view_before
                                        && !matches!(self.view, LibraryView::Playlist(_))
                                    {
                                        self.playlist_selection.ids.clear();
                                    }
                                    pinned
                                }
                            });
                        // The rows fade at the edges they scroll past; under
                        // a pinned caption, when one is up.
                        crate::sidebar::scroll_fades(ui, &out, out.inner.map_or(out.inner_rect.top(), |p| p.bottom()));
                    });

                if let Some((grip, grows)) = divider {
                    if grip.dragged() {
                        let from = crates_height.unwrap_or(drawn_crates.get());
                        let to = from + grows * grip.drag_delta().y;
                        self.config.nav_crates_height = Some(to.clamp(MIN_CRATES, max_crates));
                        ui.ctx().request_repaint();
                    }
                    // Double-click hands the list back to its rows.
                    if grip.double_clicked() {
                        self.config.nav_crates_height = None;
                    }
                    if grip.drag_stopped() || grip.double_clicked() {
                        let _ = self.config.save();
                    }
                }
            });
        self.nav = nav_state;
        if nav_panel.committed {
            self.config.nav_density = NavDensity::ALL[self.nav.tier];
            let _ = self.config.save();
        }
        self.nav_screen_rect = nav_panel.inner.as_ref().map(|p| p.response.rect);
        match sidebar_action {
            Some(SidebarAction::ImportUsbTracks(ids)) => {
                self.usb_add_to_library(ctx.clone(), ids);
            }
            Some(SidebarAction::ExportPlaylist(ids, dest)) => {
                self.confirm_playlist_export(ids, dest);
            }
            Some(SidebarAction::ExportTracks(ids, dest, pl)) => {
                self.add_to_stick(ctx, ids, dest, pl);
            }
            Some(SidebarAction::EjectUsb(vol)) => {
                self.eject_usb(ctx, &vol);
            }
            Some(SidebarAction::RescanUsb(vol)) => {
                // Only the loaded volume has a scan cache to drop; poll_usb
                // respawns the scan. Any other volume scans fresh on its next visit.
                if self.usb_loaded_for.as_deref() == Some(vol.as_path()) {
                    self.usb_loaded_for = None;
                }
            }
            Some(SidebarAction::RestoreUsb(vol)) => {
                self.usb_restore_previous(vol);
            }
            Some(SidebarAction::ConvertUsb(vol)) => {
                self.usb_convert_for_players(vol, None);
            }
            #[cfg(feature = "usb-export")]
            Some(SidebarAction::SetupUsb(vol)) => {
                self.usb_setup_confirm = Some(vol);
            }
            #[cfg(feature = "usb-export")]
            Some(SidebarAction::UpdateUsb(vol)) => {
                self.update_stick_from_library(vol);
            }
            Some(SidebarAction::SavePlaylistText(id)) => {
                self.save_playlist_text(id);
            }
            Some(SidebarAction::ImportUsbPlaylist(pid)) => {
                self.import_usb_playlist(ctx.clone(), pid);
            }
            Some(SidebarAction::SaveUsbPlaylistText(pid)) => {
                self.save_usb_playlist_text(pid);
            }
            Some(SidebarAction::NewUsbPlaylist(parent)) => {
                // Mirror the catalog flow: create under a placeholder name,
                // then hand the row straight to the inline editor. The stick
                // is written twice (create, then rename on commit) — cheap,
                // and it means the entry exists even if the app dies mid-type.
                if let Some(id) = self.usb_playlist_edit(edit::PlaylistOp::Create {
                    name: "New playlist".into(),
                    parent_id: parent,
                }) {
                    if let LibraryView::Usb(vol, _) = self.view.clone() {
                        self.view = LibraryView::Usb(vol, Some(id));
                    }
                    self.renaming = Some(Renaming {
                        id: id as Id,
                        tree: RenameTree::Usb,
                        buf: String::new(),
                        is_new: true,
                        needs_focus: true,
                    });
                }
            }
            Some(SidebarAction::RenameUsbPlaylist(id, name)) => {
                self.usb_playlist_edit(edit::PlaylistOp::Rename { id, name });
            }
            Some(SidebarAction::DeleteUsbPlaylist(id)) => {
                // Tracks only this playlist held leave the device with it,
                // as rekordbox does; that is a file delete, so it asks.
                let orphans = self.usb_playlist_orphans(id);
                if orphans.is_empty() {
                    self.usb_delete_playlist(id);
                } else {
                    self.confirm_usb_playlist_delete = Some((id, orphans));
                }
            }
            Some(SidebarAction::AddUsbTracksToPlaylist(pid, ids)) => {
                self.usb_playlist_tracks_op(pid, ids, |id, rel_paths| {
                    edit::PlaylistOp::AddTracks { id, rel_paths }
                });
            }
            Some(SidebarAction::NewPlaylist(parent)) => {
                // A row you can't see can't be named: a folded list opens.
                self.nav_unfold("playlists");
                if let Ok(cat) = Catalog::open(&self.db_path) {
                    if let Ok(id) = cat.create_playlist("New playlist", parent, false) {
                        self.view = LibraryView::Playlist(id);
                        // Start with an empty buffer (hint text shows the
                        // placeholder) so the user just types the real name and
                        // an empty name on blur means "discard this entry".
                        self.renaming = Some(Renaming {
                            id,
                            tree: RenameTree::Playlist,
                            buf: String::new(),
                            is_new: true,
                            needs_focus: true,
                        });
                    }
                }
                self.reload();
            }
            Some(SidebarAction::Rename(id, name)) => {
                if let Ok(cat) = Catalog::open(&self.db_path) {
                    let _ = cat.rename_playlist(id, &name);
                }
                self.reload();
            }
            Some(SidebarAction::EditLook(id)) => {
                self.look_editor = Some(LookEditor {
                    id,
                    search: String::new(),
                });
            }
            Some(SidebarAction::Delete(id)) => {
                if let Ok(cat) = Catalog::open(&self.db_path) {
                    let _ = cat.delete_playlist(id);
                }
                if self.view == LibraryView::Playlist(id) {
                    self.view = LibraryView::Library;
                }
                self.reload();
            }
            Some(SidebarAction::AddTracks(pid, ids)) => {
                // Was anything else written since the last reload? Asked
                // before this write, so the answer can't be this write. If
                // so the full reload below picks that up too; if not, the
                // drop's own write is the only change and the light refresh
                // is enough.
                let others_wrote = self.catalog_probe.as_mut().map_or(true, |p| p.changed());
                if let Ok(cat) = Catalog::open(&self.db_path) {
                    match cat.add_tracks(pid, &ids) {
                        Ok(n) => self.status = format!("Added {} to playlist.", util::count(n, "track")),
                        Err(e) => self.fail(format!("Couldn't add to the playlist: {e}")),
                    }
                }
                if others_wrote {
                    self.reload();
                } else {
                    self.reload_after_playlist_edit();
                }
            }
            Some(SidebarAction::OpenVinylTab(tab)) => {
                self.view = LibraryView::Vinyl;
                self.vinyl_tab = tab;
            }
            Some(SidebarAction::NewCrateSet(kind)) => {
                self.nav_unfold(match kind {
                    CrateKind::Crate => "crates",
                    CrateKind::Tag => "tags",
                });
                let placeholder = match kind {
                    CrateKind::Crate => "New crate",
                    CrateKind::Tag => "New tag",
                };
                match Catalog::open(&self.db_path).and_then(|c| c.create_crate_set(placeholder, kind)) {
                    Ok(id) => {
                        // A new crate opens, like a new playlist. A new tag
                        // does not: it is a word to mark songs with, named
                        // in place, and opening its (empty) table would throw
                        // away the view the user was marking songs in.
                        if kind == CrateKind::Crate {
                            self.view = LibraryView::CrateSet(id);
                        }
                        // An empty buffer, like a new playlist: the hint shows
                        // the placeholder, and a blank name on blur discards
                        // the set.
                        self.renaming = Some(Renaming {
                            id,
                            tree: RenameTree::CrateSet,
                            buf: String::new(),
                            is_new: true,
                            needs_focus: true,
                        });
                    }
                    Err(e) => self.fail(format!("Couldn't make the {}: {e}", kind.as_str())),
                }
                self.load_crate_sets();
            }
            Some(SidebarAction::RenameCrateSet(id, name)) => {
                let noun = self.crate_kind(id).as_str();
                if let Err(e) = Catalog::open(&self.db_path).and_then(|c| c.rename_crate_set(id, &name)) {
                    self.fail(format!("Couldn't rename the {noun}: {e}"));
                }
                self.load_crate_sets();
                // A renamed tag reads differently in the library's Tags column.
                self.reload();
            }
            Some(SidebarAction::DeleteCrateSet(id)) => {
                let kind = self.crate_kind(id);
                if let Err(e) = Catalog::open(&self.db_path).and_then(|c| c.delete_crate_set(id)) {
                    self.fail(format!("Couldn't delete the {}: {e}", kind.as_str()));
                }
                if self.view == LibraryView::CrateSet(id) {
                    self.view = match kind {
                        CrateKind::Crate => LibraryView::Vinyl,
                        CrateKind::Tag => LibraryView::Library,
                    };
                }
                self.load_crate_sets();
                self.reload();
            }
            Some(SidebarAction::AddSongs(id, songs)) => {
                self.add_songs_to_crate(id, songs);
            }
            Some(SidebarAction::TagTracks(id, ids)) => {
                let specs = self.track_specs(&ids);
                self.set_tag(id, true, specs);
            }
            Some(SidebarAction::OpenHealth) => {
                let tab = self.health_tab.clone();
                self.open_health_tab(tab, ctx);
            }
            Some(SidebarAction::ToggleSection(key)) => {
                let folded = &mut self.config.nav_collapsed;
                match folded.iter().position(|c| c == key) {
                    Some(i) => {
                        folded.remove(i);
                    }
                    None => folded.push(key.to_string()),
                }
                let _ = self.config.save();
            }
            None => {}
        }
        if self.view != prev_view {
            self.view_changed(prev_view);
        }
        // Kick off / adopt the off-thread duplicate scan after the view switch is
        // settled, so clicking the Duplicates tab starts the scan this same frame
        // (the view shows a spinner instead of a stale "no duplicates" flash).
        self.poll_duplicates(ctx);
        // Same deal for the USB device list and the viewed volume's track scan.
        self.poll_usb(ctx);

        // The songs/content area sits a shade lighter than its default panel fill
        // so it reads as raised above the nav sidebar and the top/bottom bars
        // (which keep the darker `BG`). Otherwise this is the default central frame.
        let content_frame =
            egui::Frame::central_panel(&ctx.style()).fill(crate::ui::tokens::color::content_bg());
        // How far the launch entrance has come: 0 until it starts, 1 for good
        // once it is over.
        let enter = self.entered_at.map_or(0.0, |t0| {
            let t = (ctx.input(|i| i.time) - t0) as f32 / LAUNCH_ENTER_ANIM;
            egui::emath::easing::cubic_out(t.min(1.0))
        });
        egui::CentralPanel::default()
            .frame(content_frame)
            .show(ctx, |ui| {
                let entering = (enter < 1.0).then(|| {
                    ui.multiply_opacity(enter);
                    ui.painter().add(egui::Shape::Noop)
                });
                if self.view == LibraryView::Duplicates {
                    self.draw_duplicates(ui);
                } else if self.view == LibraryView::Missing {
                    self.draw_missing(ui);
                } else if self.view == LibraryView::Liked {
                    self.draw_liked(ui, ctx);
                } else if self.view == LibraryView::Vinyl {
                    self.draw_vinyl(ui, ctx);
                } else if let LibraryView::CrateSet(id) = self.view {
                    self.draw_crate_set(ui, ctx, id);
                } else if matches!(self.view, LibraryView::Usb(..)) {
                    self.draw_usb(ui);
                } else if self.rows.is_empty()
                    && self.load_error.is_none()
                    && self.filter.trim().is_empty()
                    && self.col_filters.values().all(|v| v.trim().is_empty())
                {
                    // Nothing to show and no filter hiding anything: the view
                    // really is empty, so explain how to fill it. A filter that
                    // hides every row is not this case — it falls through to the
                    // table below, which keeps its header (and the per-column
                    // filter popups) up over an empty body, the way a table with
                    // no matches should look.
                    let in_playlist = matches!(self.view, LibraryView::Playlist(_));
                    let is_recent = self.view == LibraryView::RecentlyAdded;
                    ui.centered_and_justified(|ui| {
                        ui.vertical_centered(|ui| {
                            if is_recent {
                                ui.heading("All caught up");
                                ui.add_space(6.0);
                                ui.label(
                                    "New imports show here until they're analyzed and \
                                 song-data fetched.",
                                );
                            } else if in_playlist {
                                ui.heading("Empty playlist");
                                ui.add_space(6.0);
                                ui.label("Drag tracks here from “Library” to add them");
                                ui.label(
                                    "Hold ⌥ Option while dragging to drop straight into your DJ app.",
                                );
                            } else {
                                ui.heading("Your catalog is empty");
                                ui.add_space(6.0);
                                ui.label("Drag a folder of music anywhere onto this window,");
                                ui.label("or pick one to scan into your catalog.");
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new(
                                        "Source files are never moved or modified.",
                                    )
                                    .weak(),
                                );
                                ui.add_space(14.0);
                                if ui
                                    .add(egui::Button::new(
                                        egui::RichText::new("  Add songs…  ")
                                            .font(crate::ui::tokens::font::headline()),
                                    ))
                                    .clicked()
                                {
                                    self.open_panel(pick::Panel::Folder, pick::Then::ScanFolder);
                                }
                            }
                        });
                    });
                } else {
                    // The table's own filter, above the rows it narrows. Only
                    // on the views actually backed by table rows — Duplicates,
                    // Missing, Vinyl and USB render from their own caches and
                    // return early above.
                    self.draw_table_filter_bar(ui);
                    self.draw_table(ui);
                    // An open playlist gets a tiny info glyph over the table's
                    // top-right corner with its rollup totals on hover.
                    if let LibraryView::Playlist(pid) = self.view {
                        self.draw_playlist_info_glyph(ui, pid);
                    }
                }
                if let Some(from) = entering {
                    // Only the paint moves: slots, ids and hit rects are
                    // final from the first frame, so nothing re-flows.
                    let panel = ui.clip_rect();
                    let rise = egui::emath::TSTransform::from_translation(egui::vec2(
                        0.0,
                        LAUNCH_ENTER_RISE * (1.0 - enter),
                    ));
                    ctx.graphics_mut(|g| {
                        let list = g.entry(ui.layer_id());
                        for i in from.0..list.next_idx().0 {
                            list.mutate_shape(egui::layers::ShapeIdx(i), |s| {
                                s.clip_rect = rise.mul_rect(s.clip_rect).intersect(panel);
                                s.shape.transform(rise);
                            });
                        }
                    });
                    ctx.request_repaint();
                }
            });

        // Native drag-out to rekordbox/Finder. Every row drag (table, player
        // bar, search box) carries an egui payload for the in-window targets:
        // sidebar playlists, playlist reorder, the Library tab for device
        // rows. It becomes an `NSDraggingSession` carrying the tracks' files
        // the moment ⌥ is held, the pointer leaves the window or another app
        // comes to the front: nothing in-app can take a drop outside, and ⌥
        // asks for the file drag right away. Sources set the payload once at drag start and it is cleared
        // here, so a gesture starts at most one session; AppKit then tracks
        // it to the drop on its own. Esc is egui's own: `DragAndDrop` drops
        // the payload. Polled via AppKit (`pointer_pos`) because egui's own
        // pointer can go stale at the window edge.
        if ctx.input(|i| i.pointer.any_pressed()) {
            self.native_drag_paths.clear();
        }
        let ids = egui::DragAndDrop::payload::<DraggedTracks>(ctx)
            .map(|p| p.0.clone())
            .or_else(|| egui::DragAndDrop::payload::<crate::DraggedUsbTracks>(ctx).map(|p| p.0.clone()));
        if let Some(ids) = ids {
            // Switching apps mid-drag (⌘Tab) asks for the file drag too: the
            // other app may sit over this window, so the pointer never
            // reads as outside.
            let (alt, down, esc, away) = ctx.input(|i| {
                (i.modifiers.alt, i.pointer.primary_down(), i.key_pressed(egui::Key::Escape), !i.focused)
            });
            let outside = macos_drag::pointer_pos(frame)
                .is_some_and(|p| !ctx.screen_rect().expand(2.0).contains(p));
            if down && !esc && (alt || outside || away) {
                let paths = self.native_paths_for(&ids);
                if !paths.is_empty() {
                    egui::DragAndDrop::clear_payload(ctx);
                    macos_drag::begin_file_drag(frame, &paths);
                    // AppKit owns the gesture from here and never delivers its
                    // mouse-up to the window; egui gets one from
                    // `raw_input_hook` next pass, so the button is not left
                    // down until the next click.
                    self.native_drag_release = macos_drag::pointer_pos(frame);
                    // Let handle_file_drop recognise (and ignore) these files
                    // dropped back onto our own window.
                    self.native_drag_paths = paths;
                }
            }
        }

        // While songs are being carried to a crate, say how many at the
        // pointer, the way a track drag does.
        if let Some(payload) = egui::DragAndDrop::payload::<DraggedSongs>(ctx) {
            crate::ui::drag_chip(ctx, util::count(payload.0.len(), "song"));
        }

        // Drop a folder / audio files from Finder anywhere on the window to import.
        self.handle_file_drop(ctx, frame);

        // Modal-style window — draw last so it floats on top.
        let mut open = self.convert_modal.is_some();
        let mut close_modal = false;
        let mut start_convert: Option<()> = None;
        let mut pick_out_dir = false;
        if let Some(modal) = self.convert_modal.as_mut() {
            crate::ui::window::Window::new("Convert track")
                .open(&mut open)
                .show(ctx, |ui| {
                    // Fixed, narrow width: without a cap the long source path
                    // used to dictate how wide the dialog opened.
                    ui.set_width(400.0);
                    // Which track this acts on. Name/tag editing lives in the
                    // inspector (right panel) — this dialog is transcode only,
                    // so the header is identification, not another edit surface.
                    ui.label(egui::RichText::new(&modal.track_label).strong());
                    // File name only, full path on hover: the path is long
                    // enough to set the dialog's whole width on its own.
                    let src = modal.source_path.clone();
                    let name = src
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| src.display().to_string());
                    ui.label(egui::RichText::new(name).small().weak())
                        .on_hover_note(src.display().to_string());
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(4.0);

                    egui::Grid::new("convert_grid")
                        .num_columns(2)
                        .spacing([12.0, 7.0])
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new("Source").weak().small());
                            ui.label(format_label(modal.source_format));
                            ui.end_row();

                            ui.label(egui::RichText::new("Target").weak().small());
                            egui::ComboBox::from_id_salt("target_format")
                                .selected_text(format_label(modal.target))
                                .show_ui(ui, |ui| {
                                    for &f in &CONVERT_TARGETS {
                                        ui.selectable_value(&mut modal.target, f, format_label(f));
                                    }
                                });
                            ui.end_row();

                            ui.label(egui::RichText::new("Bitrate").weak().small());
                            let lossy = matches!(modal.target, Format::Mp3 | Format::Aac);
                            ui.horizontal(|ui| {
                                ui.add_enabled(
                                    lossy,
                                    crate::ui::field::Field::singleline(&mut modal.bitrate_kbps)
                                        .hint(default_bitrate_hint(modal.target))
                                        .width(70.0),
                                );
                                ui.label(
                                    egui::RichText::new(if lossy { "kbps" } else { "lossless" })
                                        .weak()
                                        .small(),
                                );
                            });
                            ui.end_row();

                            ui.label(egui::RichText::new("Output").weak().small());
                            ui.horizontal(|ui| {
                                let text = match &modal.out_dir {
                                    Some(p) => p.display().to_string(),
                                    None => "(alongside source)".into(),
                                };
                                ui.label(egui::RichText::new(text).monospace().small());
                                if ui.small_button("Pick…").clicked() {
                                    pick_out_dir = true;
                                }
                                if modal.out_dir.is_some() && ui.small_button("Clear").clicked() {
                                    modal.out_dir = None;
                                }
                            });
                            ui.end_row();

                            ui.label(egui::RichText::new("In place").weak().small());
                            ui.checkbox(&mut modal.in_place, "Replace the source file");
                            ui.end_row();
                        });

                    if modal.in_place {
                        ui.add_space(2.0);
                        ui.label(crate::ui::icon_text_in(
                            named(icons::WARNING),
                            "Original file removed, catalog repointed",
                            font::body(),
                            color::CAUTION,
                        ));
                    }

                    if let Some(err) = &modal.error {
                        ui.add_space(4.0);
                        ui.colored_label(egui::Color32::LIGHT_RED, err);
                    }

                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(6.0);
                    let busy = self.job_rx.is_some();
                    match choices(
                        ui,
                        &[Choice::cancel("Cancel"), Choice::primary("Convert").enabled(!busy)],
                    ) {
                        Some(0) => close_modal = true,
                        Some(_) => start_convert = Some(()),
                        None => {}
                    }
                });
        }
        // Apply deferred modal actions to satisfy the borrow checker.
        if pick_out_dir {
            self.open_panel(pick::Panel::Folder, pick::Then::ConvertOutDir);
        }
        if start_convert.is_some() {
            let modal_clone = self.convert_modal.as_ref().map(|m| ConvertModal {
                track_id: m.track_id,
                track_label: m.track_label.clone(),
                source_path: m.source_path.clone(),
                source_format: m.source_format,
                target: m.target,
                bitrate_kbps: m.bitrate_kbps.clone(),
                out_dir: m.out_dir.clone(),
                in_place: m.in_place,
                error: None,
            });
            if let Some(m) = modal_clone {
                match self.spawn_convert(ctx.clone(), &m) {
                    Ok(()) => close_modal = true,
                    Err(e) => {
                        if let Some(cur) = self.convert_modal.as_mut() {
                            cur.error = Some(e);
                        }
                    }
                }
            }
        }
        if close_modal || !open {
            self.convert_modal = None;
        }

        self.draw_cover_drop(ctx);
        self.draw_batch_convert(ctx);
        self.draw_artwork_review(ctx);
        self.draw_settings(ctx);
        self.draw_tracklist_window(ctx);
        self.draw_clear_db_confirm(ctx);
        self.draw_clear_dug_confirm(ctx);
        self.draw_look_editor(ctx);
        self.draw_bulk_write_confirm(ctx);
        self.draw_delete_confirm(ctx);
        self.draw_usb_delete_confirm(ctx);
        self.draw_usb_playlist_delete_confirm(ctx);
        self.draw_usb_convert_confirm(ctx);
        #[cfg(feature = "usb-export")]
        self.draw_usb_update_confirm(ctx);
        self.draw_vinyl_edit_confirm(ctx);
        self.draw_collect_wanted(ctx);
        self.draw_dig_window(ctx);
        self.draw_vinyl_sheet(ctx, frame);
        self.draw_versions(ctx);
        self.draw_wantlist_watch(ctx);
        self.draw_browse_page(ctx);
        self.draw_failure_report(ctx);
        self.draw_hidden_format_notice(ctx);
        #[cfg(feature = "usb-export")]
        self.draw_export_confirm(ctx);
        #[cfg(feature = "usb-export")]
        self.draw_usb_setup_confirm(ctx);
        // Drawn last so the welcome tour sits above every other window on a
        // first launch.
        self.draw_tour(ctx);

        // Keep the UI moving while a worker thread is active, or while there are
        // still fetched covers queued for the user to review.
        if self.is_busy() || !self.artwork_queue.is_empty() || self.artwork_saving {
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }
    }
}

/// The USB device scan, run on a worker thread: find every audio file on the
/// volume and read its tags, then — when the volume carries a rekordbox
/// export — read the export's playlist tree and resolve each playlist entry's
/// pdb path to a scanned track. FAT32 is case-insensitive, so paths match on
/// the lowercased volume-relative form; entries whose file wasn't found (or
/// failed to scan) drop out of the playlist rather than showing as dead rows.
/// The CDJ path: build a browsable device view from `export.pdb` alone, in
/// milliseconds, without touching a single audio file. This is exactly how a
/// player opens a stick instantly — every listed field (title, artist, album,
/// genre, BPM, key, duration, bitrate, playlists, even cover art via the
/// pre-extracted `PIONEER/ARTWORK` JPEGs) was written into the database at
/// export time. The full file scan then runs behind it and *replaces* these
/// rows with real tag reads (see the two-stage send in `poll_usb`'s worker).
///
/// Waveforms off the stick's own ANLZ pair for one pdb track — the same
/// preview the player draws, converted to catalog shapes so device rows
/// render like library rows without decoding any audio. Empty when the
/// export was never analyzed (the background analyzer fills those in).
fn usb_anlz_waveforms(vol: &Path, t: &ordnung_rbdb::pdb::RbTrack) -> (Vec<u8>, Vec<u8>) {
    t.analyze_path
        .as_deref()
        .and_then(|ap| ordnung_rbdb::anlz::read_waveforms(&ordnung_rbdb::export::on_volume(vol, ap).ok()?))
        .map(|w| (w.preview, w.bands))
        .unwrap_or_default()
}

/// `None` when the stick has no rekordbox export — a plain stick has no fast
/// path and pays the file scan as before.
pub(crate) fn read_usb_pdb(vol: &Path) -> Option<UsbScan> {
    let export = ordnung_rbdb::pdb::read_stick(vol).ok()?;
    if export.tracks.is_empty() {
        return None;
    }

    // Synthesize the same shape the file scan produces, so everything
    // downstream (rows, selection, preview, playlists) works unchanged.
    let mut ids: Vec<u32> = export.tracks.keys().copied().collect();
    ids.sort_by(|a, b| export.tracks[a].file_path.cmp(&export.tracks[b].file_path));
    let mut tracks = Vec::with_capacity(ids.len());
    let mut pdb_info = HashMap::new();
    let mut index_by_id: HashMap<u32, usize> = HashMap::new();
    for id in ids {
        let t = &export.tracks[&id];
        // A row whose path leaves the device (a corrupt pdb) gets no row
        // here: nothing to play, and no stick write can reach it.
        let Ok(abs) = ordnung_rbdb::export::on_volume(vol, &t.file_path) else { continue };
        let mut tags = ordnung_core::model::Tags::default();
        tags.title = (!t.title.is_empty()).then(|| t.title.clone());
        tags.artist = t.artist.clone();
        tags.album = t.album.clone();
        tags.genre = t.genre.clone();
        tags.comment = (!t.comment.is_empty()).then(|| t.comment.clone());
        tags.year = (t.year != 0).then_some(t.year);
        let i = tracks.len();
        index_by_id.insert(id, i);
        pdb_info.insert(
            i,
            UsbPdbInfo::from_row(vol, id, t),
        );
        tracks.push(ScannedTrack {
            source_path: abs.to_string_lossy().into_owned(),
            format: scan::format_from_ext(&abs),
            properties: ordnung_core::model::AudioProperties {
                sample_rate_hz: t.sample_rate_hz,
                bit_depth: None,
                channels: 0,
                duration_ms: u64::from(t.duration_s) * 1000,
                bitrate_kbps: (t.bitrate_kbps != 0).then_some(t.bitrate_kbps),
            },
            tags,
            cover_thumb: None,
            fingerprint: None,
            src_size: None,
            src_mtime: None,
        });
    }

    // Playlists resolve by track id directly — no path matching needed when
    // both sides come from the same database.
    let mut playlist_tracks: HashMap<u32, Vec<usize>> = HashMap::new();
    for (playlist, track_ids) in &export.entries {
        let indices: Vec<usize> = track_ids
            .iter()
            .filter_map(|tid| index_by_id.get(tid).copied())
            .collect();
        playlist_tracks.insert(*playlist, indices);
    }
    for p in &export.playlists {
        if !p.is_folder {
            playlist_tracks.entry(p.id).or_default();
        }
    }

    Some(UsbScan {
        vol: vol.to_path_buf(),
        tracks,
        playlists: export.playlists,
        playlist_tracks,
        pdb_info,
        complete: false,
    })
}

/// The library tracks a stick holds, by file name lowercased (the stick is
/// FAT32), the key the exporter matches on. A name two library tracks share
/// goes to the one whose file size equals the stick file's; when none or
/// several do, nothing says which one is on the stick, and exporting both
/// would copy a second file: skipped.
#[cfg(feature = "usb-export")]
fn shared_track_ids<'a>(
    stick: impl Iterator<Item = (&'a str, u64)>,
    library: &[(Id, String, u64)],
) -> Vec<Id> {
    let name_of = |p: &str| Path::new(p).file_name().map(|n| n.to_string_lossy().to_lowercase());
    let mut by_name: HashMap<String, Vec<(Id, u64)>> = HashMap::new();
    for (id, path, size) in library {
        if let Some(name) = name_of(path) {
            by_name.entry(name).or_default().push((*id, *size));
        }
    }
    let mut ids: Vec<Id> = stick
        .filter_map(|(path, size)| Some((name_of(path)?, size)))
        .filter_map(|(name, size)| match by_name.get(&name)?.as_slice() {
            [(id, _)] => Some(*id),
            many => match many.iter().filter(|(_, s)| *s == size).collect::<Vec<_>>().as_slice() {
                [(id, _)] => Some(*id),
                _ => None,
            },
        })
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// Each scanned file on a stick by its path under `vol`, in the export's
/// own key form (lowercase, FAT32 is case-insensitive; NFC, macOS hands the
/// names back decomposed while rekordbox stores them composed): this is how
/// pdb rows find their files.
fn usb_rel_index(vol: &Path, tracks: &[ScannedTrack]) -> HashMap<String, usize> {
    tracks
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            let rel = Path::new(&t.source_path).strip_prefix(vol).ok()?.to_string_lossy();
            Some((ordnung_rbdb::export::path_key(&rel), i))
        })
        .collect()
}

/// Each export playlist's entries as indices into the scanned files. A
/// playlist with no resolvable tracks still shows (empty), so the tree
/// mirrors what the player would list.
fn usb_playlist_tracks(
    export: &ordnung_rbdb::pdb::RbExport,
    by_rel: &HashMap<String, usize>,
) -> HashMap<u32, Vec<usize>> {
    let mut out: HashMap<u32, Vec<usize>> = export
        .entries
        .iter()
        .map(|(pid, tids)| {
            let indices = tids
                .iter()
                .filter_map(|tid| {
                    let rel = export.tracks.get(tid)?.file_path.trim_start_matches('/');
                    by_rel.get(&rel.to_lowercase()).copied()
                })
                .collect();
            (*pid, indices)
        })
        .collect();
    for p in export.playlists.iter().filter(|p| !p.is_folder) {
        out.entry(p.id).or_default();
    }
    out
}

impl UsbPdbInfo {
    /// What the pdb row `id` of a stick at `vol` says about its track.
    fn from_row(vol: &Path, id: u32, t: &ordnung_rbdb::pdb::RbTrack) -> Self {
        let on_stick = |p: &String| ordnung_rbdb::export::on_volume(vol, p).ok();
        let (waveform, waveform_bands) = usb_anlz_waveforms(vol, t);
        UsbPdbInfo {
            bpm: t.bpm(),
            key: t.key.clone(),
            artwork_path: t.artwork_path.as_ref().and_then(on_stick),
            waveform,
            waveform_bands,
            anlz_path: t.analyze_path.as_ref().and_then(on_stick),
            pdb_id: Some(id),
            added_at: crate::util::ymd_to_unix(&t.date_added),
        }
    }
}

pub(crate) fn scan_usb_volume(vol: PathBuf) -> UsbScan {
    let files = scan::discover(&vol);
    // Tag reads are per-file and independent; rayon keeps a big stick from
    // taking minutes. Unreadable files are skipped, not fatal.
    let mut tracks: Vec<ScannedTrack> = files
        .par_iter()
        .filter_map(|p| scan::scan_file(p).ok())
        .collect();
    tracks.sort_by(|a, b| a.source_path.cmp(&b.source_path));

    let mut playlists = Vec::new();
    let mut playlist_tracks: HashMap<u32, Vec<usize>> = HashMap::new();
    let mut pdb_info: HashMap<usize, UsbPdbInfo> = HashMap::new();
    let pdb = vol.join("PIONEER").join("rekordbox").join("export.pdb");
    if pdb.is_file() {
        if let Ok(export) = ordnung_rbdb::pdb::read_stick(&vol) {
            let by_rel_path = usb_rel_index(&vol, &tracks);
            playlist_tracks = usb_playlist_tracks(&export, &by_rel_path);
            playlists = export.playlists;
            // The pdb rows carry what rekordbox analyzed (tempo, key); hang
            // it off each scanned file so the table can show the same numbers
            // the player would — resolved by the same case-insensitive
            // relative path the playlists use.
            for (&id, t) in &export.tracks {
                let rel = t.file_path.trim_start_matches('/').to_lowercase();
                if let Some(&i) = by_rel_path.get(&rel) {
                    let info = UsbPdbInfo::from_row(&vol, id, t);
                    if info.bpm.is_some()
                        || info.key.is_some()
                        || info.artwork_path.is_some()
                        || !info.waveform.is_empty()
                        || info.anlz_path.is_some()
                        || info.added_at.is_some()
                    {
                        pdb_info.insert(i, info);
                    }
                }
            }
        }
    }
    UsbScan {
        vol,
        tracks,
        playlists,
        playlist_tracks,
        pdb_info,
        complete: true,
    }
}

/// A status-bar progress bar: `done` of `total`, labelled `text`, as tall as
/// the row's controls so the Cancel beside it lines up.
fn status_progress(ui: &mut egui::Ui, done: usize, total: usize, text: String) {
    let frac = (done as f32 / total as f32).clamp(0.0, 1.0);
    ui.add(
        egui::ProgressBar::new(frac)
            .desired_width(180.0)
            .desired_height(ui.spacing().interact_size.y)
            .text(text),
    );
}

#[cfg(test)]
mod usb_scan_tests {
    use super::*;

    /// End-to-end device scan against a synthetic rekordbox stick: the real
    /// `num_rows` export.pdb fixture (104 playlists / 3886 tracks) plus audio
    /// files placed at the paths of playlist 11's first three entries. The
    /// scan must find the files, read the playlist tree, and resolve exactly
    /// those entries — in playlist order — to scanned-track indices.
    #[test]
    fn fake_stick_resolves_playlists() {
        let vol = std::env::temp_dir().join("ordnung-fake-usb-test");
        let _ = std::fs::remove_dir_all(&vol);
        let rb = vol.join("PIONEER/rekordbox");
        std::fs::create_dir_all(&rb).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../ordnung-rbdb/tests/fixtures/num_rows_export.pdb");
        std::fs::copy(fixture, rb.join("export.pdb")).unwrap();
        // Playlist 11 ("2.1 VIBEY TECHNO DEEPER") entries 1–3 in the pdb.
        let paths = [
            "Contents/Aleksi Perala/CBS024X/Aleksi Perala - A2 - 128C70 123.7.mp3",
            "Contents/Anthony Rother/Mistress 12/A1  Anthony Rother - Heaven To Heaven_MMM.wav",
            "Contents/Anthony Rother/Mistress 12/B1  Anthony Rother - Ab Ab Ab_MMM.wav",
        ];
        let sample = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../testdata/seeker-sample/Rezzett-Doyce.mp3");
        for p in paths {
            let dst = vol.join(p);
            std::fs::create_dir_all(dst.parent().unwrap()).unwrap();
            std::fs::copy(&sample, dst).unwrap();
        }

        let scan = scan_usb_volume(vol.clone());
        assert_eq!(scan.tracks.len(), 3, "all three files scanned");
        assert_eq!(scan.playlists.len(), 104, "full playlist tree read");
        let pl11 = scan.playlists.iter().find(|p| p.id == 11).unwrap();
        assert_eq!(pl11.name, "2.1 VIBEY TECHNO DEEPER");
        assert!(!pl11.is_folder);
        // Only the three planted files resolve; they come back in playlist
        // (entry-index) order, which here is the pdb path order above.
        let got: Vec<String> = scan.playlist_tracks[&11]
            .iter()
            .map(|&i| scan.tracks[i].source_path.clone())
            .collect();
        let want: Vec<String> = paths
            .iter()
            .map(|p| vol.join(p).to_string_lossy().into_owned())
            .collect();
        assert_eq!(got, want);
        // A playlist whose files aren't on the stick is present but empty.
        assert_eq!(scan.playlist_tracks[&48], Vec::<usize>::new());

        // Each planted file also picked up the analysis summary from its pdb
        // row — the BPM rekordbox itself computed (values read from the
        // fixture; these three rows carry no key). This is what fills the
        // table's BPM column without decoding any audio.
        let bpms: Vec<Option<f32>> = scan.playlist_tracks[&11]
            .iter()
            .map(|i| scan.pdb_info.get(i).and_then(|p| p.bpm))
            .collect();
        assert_eq!(bpms, vec![Some(124.0), Some(130.11), Some(130.3)]);
        let _ = std::fs::remove_dir_all(&vol);
    }

    /// The CDJ path: a rekordbox stick opens instantly from its pdb — every
    /// row listed with title/artist/duration and the player's BPM, playlists
    /// resolved by track id — before a single audio file has been read. (This
    /// stick has NO audio files at all, which is the proof.)
    #[test]
    fn pdb_fast_path_builds_the_full_view_without_reading_audio() {
        let vol = std::env::temp_dir().join("ordnung-fake-usb-pdb-test");
        let _ = std::fs::remove_dir_all(&vol);
        let rb = vol.join("PIONEER/rekordbox");
        std::fs::create_dir_all(&rb).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../ordnung-rbdb/tests/fixtures/num_rows_export.pdb");
        std::fs::copy(fixture, rb.join("export.pdb")).unwrap();

        let scan = read_usb_pdb(&vol).expect("rekordbox stick has a fast path");
        assert!(
            !scan.complete,
            "the pdb view is stage 1, not the final scan"
        );
        assert_eq!(scan.tracks.len(), 3886);
        assert_eq!(scan.playlists.len(), 104);
        // Full playlist resolution straight from the database — the file scan
        // could only ever resolve files that exist, but the pdb lists all 65.
        assert_eq!(scan.playlist_tracks[&11].len(), 65);

        // Spot-check one synthesized row against the fixture's known values.
        let i = scan
            .tracks
            .iter()
            .position(|t| t.tags.artist.as_deref() == Some("Andreas Gehm"))
            .expect("fixture row present");
        let t = &scan.tracks[i];
        assert_eq!(t.tags.album.as_deref(), Some("The Worst of Gehm"));
        assert_eq!(t.tags.year, Some(2017));
        assert_eq!(t.properties.duration_ms, 385_000);
        assert_eq!(t.properties.bitrate_kbps, Some(320));
        let info = scan.pdb_info.get(&i).expect("analysis summary");
        assert_eq!(info.bpm, Some(119.0));
        assert!(info
            .artwork_path
            .as_ref()
            .is_some_and(|p| p.ends_with("PIONEER/Artwork/00001/a1.jpg")));

        // A plain stick has no fast path.
        let plain = std::env::temp_dir().join("ordnung-fake-usb-plain-test");
        let _ = std::fs::remove_dir_all(&plain);
        std::fs::create_dir_all(&plain).unwrap();
        assert!(read_usb_pdb(&plain).is_none());
        let _ = std::fs::remove_dir_all(&vol);
        let _ = std::fs::remove_dir_all(&plain);
    }
}

#[cfg(all(test, feature = "usb-export"))]
mod stick_update_tests {
    use super::*;

    /// A stick row finds its library track by file name whatever the case
    /// (FAT32); a name two library tracks share goes to the one of the
    /// stick file's size, or is skipped when that doesn't settle it; a
    /// track only on the stick matches nothing.
    #[test]
    fn shared_tracks_match_by_file_name_and_size_breaks_ties() {
        let library = vec![
            (1, "/lib/A/one.mp3".to_string(), 10),
            (2, "/lib/B/Two.aiff".to_string(), 20),
            (3, "/lib/C/dup.mp3".to_string(), 30),
            (4, "/lib/D/dup.mp3".to_string(), 31),
            (5, "/lib/E/twin.mp3".to_string(), 40),
            (6, "/lib/F/twin.mp3".to_string(), 40),
        ];
        let stick = [
            ("/Contents/ONE.mp3", 10),
            ("/Contents/two.aiff", 999),
            ("/Contents/dup.mp3", 31),
            ("/Contents/twin.mp3", 40),
            ("/Contents/only-here.mp3", 1),
        ];
        assert_eq!(shared_track_ids(stick.iter().copied(), &library), vec![1, 2, 4]);
        assert!(shared_track_ids(std::iter::empty(), &library).is_empty());
    }
}
