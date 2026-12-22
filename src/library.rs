// Copyright © The Daybrite Project
// SPDX-License-Identifier: GPL-2.0-or-later
//! What the library shows: the start page's Favorites and Frequently Visited, and the
//! Bookmarks and History lists. Reads go to the library worker ([`crate::store`]) and land in
//! signals that keep their last value while the next read runs.

use std::future::Future;

use day::prelude::*;
use day_persistence::DbError;
use netskip_model::address;
use netskip_model::complete::{self, Candidate};
use netskip_model::history::{self, ClearRange, DayGroup};

use crate::browser::{Browser, Destination, Tab};
use crate::chrome::site_icon;
use crate::store::{self, Bookmark, HistoryPage};
use crate::{res, settings};

day::routes! {
    /// The library's lists.
    pub enum Pane {
        Bookmarks => "bookmarks",
        History => "history",
        Downloads => "downloads",
    }
}

thread_local! {
    /// Bumped after every committed library write; every library snapshot refetches on it.
    // `global`: created on first use, wherever that is, and never disposed with that scope.
    static VERSION: Signal<u64> = Signal::global(0);
}

/// The library changed: refresh everything showing it.
pub fn changed() {
    VERSION.with(|v| v.update(|n| *n += 1));
}

fn version() -> u64 {
    VERSION.with(|v| v.get())
}

/// A read-only projection of the current query. Library revisions refetch without clearing
/// its value; a different query clears it, and a superseded fetch never lands.
fn snapshot<S, T, F>(
    initial: T,
    source: impl Fn() -> S + 'static,
    fetch: impl Fn(S) -> F + 'static,
) -> Memo<T>
where
    S: Clone + PartialEq + 'static,
    T: Clone + PartialEq + 'static,
    F: Future<Output = Result<T, DbError>> + 'static,
{
    let data = AsyncData::new(source, fetch);
    watch(version, move |_, _| data.refetch());
    Effect::new(move || {
        data.with_error(|error| {
            if let Some(error) = error {
                warn!("library read failed: {error}");
            }
        })
    });
    Memo::new(move || data.value().unwrap_or_else(|| initial.clone()))
}

/// Every bookmark, in order. Tracked.
pub fn bookmarks() -> Memo<Vec<Bookmark>> {
    snapshot(Vec::new(), || (), |_| store::read(store::bookmarks))
}

/// History, newest first, filtered by `query`.
pub fn history_pages(query: Signal<String>) -> Memo<Vec<HistoryPage>> {
    snapshot(
        Vec::new(),
        move || query.get(),
        |q| store::read(move |db| store::history(db, &q, 1000)),
    )
}

/// The start page's sites, from recent history and bookmarks.
fn recent() -> Memo<Vec<Candidate>> {
    snapshot(
        Vec::new(),
        || (),
        |_| store::read(|db| store::recent_candidates(db, 400)),
    )
}

/// Bookmark a page, or remove its bookmark when it has one.
pub fn toggle_bookmark(url: String, title: String) {
    let done = store::write(move |db| match store::bookmark_for(db, &url)? {
        Some(b) => store::remove_bookmark(db, b.id),
        None => store::add_bookmark(db, &url, &title, crate::now_ms()).map(|_| ()),
    });
    day::task(async move {
        if let Err(e) = done.await {
            error!("changing a bookmark failed: {e}");
        }
        changed();
    });
}

/// Whether the page has a bookmark, against the bookmarks snapshot `marks`. Tracked.
pub fn is_bookmarked(marks: Memo<Vec<Bookmark>>, url: &str) -> bool {
    let key = address::history_key(url);
    key.is_some() && marks.with(|m| m.iter().any(|b| address::history_key(&b.url) == key))
}

fn remove_bookmark(id: u64) {
    let done = store::write(move |db| store::remove_bookmark(db, id));
    day::task(async move {
        let _ = done.await;
        changed();
    });
}

fn move_bookmark(id: u64, index: usize) {
    let done = store::write(move |db| store::move_bookmark(db, id, index));
    day::task(async move {
        let _ = done.await;
        changed();
    });
}

fn delete_history(ids: Vec<u64>) {
    let done = store::write(move |db| store::delete_pages(db, &ids));
    day::task(async move {
        let _ = done.await;
        changed();
    });
}

// ---------------------------------------------------------------------------------------------
// The start page
// ---------------------------------------------------------------------------------------------

/// The page a new tab shows: Favorites (the bookmarks) and Frequently Visited sites, as icon
/// tiles, like Safari's start page.
pub fn start_page(browser: Browser, tab: Tab) -> impl Piece {
    let marks = bookmarks();
    let recent = recent();
    let frequent = move || {
        if !settings::SHOW_FREQUENT.get() || tab.private {
            return Vec::new();
        }
        complete::top_sites(&recent.get(), crate::now_ms(), 8)
    };
    let open = move |url: String| browser.open_address(&url, crate::native::click_destination());
    let section_title = |text: LocalizedText| {
        label(text)
            .font(Font::Title3)
            .bold()
            .a11y(|a| a.role(Role::Heading(2)))
            .padding(Insets::new(0.0, 4.0, 8.0, 4.0))
    };
    scroll(
        column((
            when(
                move || tab.private,
                move || {
                    row((
                        vector(res::vectors::incognito)
                            .tint(SystemColor::SecondaryText)
                            .a11y(|a| a.decorative())
                            .frame(28.0, 28.0),
                        label(res::str::private_explainer()).secondary(),
                    ))
                    .spacing(Space::S)
                    .padding(Space::M)
                    .card()
                    .id(day::id!(private_explainer))
                },
            ),
            section_title(res::str::favorites()),
            when(
                move || marks.with(Vec::is_empty),
                || {
                    label(res::str::favorites_empty())
                        .secondary()
                        .padding(Insets::new(0.0, 4.0, 8.0, 4.0))
                        .id(day::id!(favorites_empty))
                },
            ),
            row((each(
                items(move || marks.get(), |b: &Bookmark| b.id),
                move |slot: ItemSlot<Bookmark, u64>| {
                    let url = move || slot.field(|b| b.url.clone());
                    let title = move || {
                        slot.field(|b| {
                            if b.title.trim().is_empty() {
                                address::display(&b.url, false)
                            } else {
                                b.title.clone()
                            }
                        })
                    };
                    start_tile(url, title, move || open(url()))
                        .context_menu(move || {
                            let id = slot.key();
                            let u = url();
                            vec![
                                menu_item(res::str::open_in_new_tab()).action(move || {
                                    browser.open(&u, true, tab.private, None);
                                }),
                                menu_separator(),
                                menu_item(res::str::remove_bookmark())
                                    .action(move || remove_bookmark(id)),
                            ]
                        })
                        .id_of(move || day::id!(favorite, slot.key()))
                },
            ),))
            .fit(RowFit::Wrap { run_spacing: 16.0 })
            .spacing(16.0),
            when(
                move || !frequent().is_empty(),
                move || {
                    column((
                        section_title(res::str::frequently_visited()),
                        row((each(
                            items(frequent, |c: &Candidate| c.url.clone()),
                            move |slot: ItemSlot<Candidate, String>| {
                                let url = move || slot.field(|c| c.url.clone());
                                let title = move || {
                                    slot.field(|c| {
                                        if c.title.trim().is_empty() {
                                            address::display(&c.url, false)
                                        } else {
                                            c.title.clone()
                                        }
                                    })
                                };
                                start_tile(url, title, move || open(url()))
                                    .id_of(move || day::id!(frequent, slot.key()))
                            },
                        ),))
                        .fit(RowFit::Wrap { run_spacing: 16.0 })
                        .spacing(16.0),
                    ))
                    .align(HAlign::Leading)
                    .spacing(Space::S)
                },
            ),
        ))
        .align(HAlign::Leading)
        .spacing(Space::M)
        .padding(Space::L)
        .grow(Dimension::Width)
        .max_width(860.0)
        .aligned(Alignment::Top)
        .grow(Dimension::Width),
    )
    .background(SystemColor::Background)
    .id(day::id!(start_page, tab.id))
}

/// One site on the start page: its icon over its name.
fn start_tile(
    url: impl Fn() -> String + Copy + 'static,
    title: impl Fn() -> String + Copy + 'static,
    action: impl Fn() + 'static,
) -> impl Piece {
    column((
        site_icon(url, 60.0),
        label(title)
            .font(Font::Caption)
            .max_lines(2)
            .align(TextAlign::Center)
            .width(76.0),
    ))
    .spacing(6.0)
    .width(80.0)
    .on_tap(action)
    .a11y(move |a| a.role(Role::Button).label(title))
}

// ---------------------------------------------------------------------------------------------
// Bookmarks and History
// ---------------------------------------------------------------------------------------------

/// Phones and tablets: the library's search is the platform's page search (a
/// `UISearchController` under the sheet's navigation bar, the app bar's search action on
/// Android). The desktops' sheets have no toolbar of their own, so they show a field.
const TOUCH: bool = cfg!(any(
    target_os = "ios",
    target_os = "android",
    target_env = "ohos"
));

/// Escape on a native sheet and system Back both request dismissal through
/// this binding. Cancel an edit first, leaving the library and filter intact.
#[derive(Clone, Copy)]
struct LibrarySheet {
    pane: Signal<Option<Pane>>,
    editor: Signal<Option<Bookmark>>,
    saving: Signal<bool>,
}

impl Binding<Option<Pane>> for LibrarySheet {
    fn read(&self) -> Option<Pane> {
        self.pane.get()
    }
    fn peek(&self) -> Option<Pane> {
        self.pane.get_untracked()
    }
    fn write(&self, pane: Option<Pane>) {
        if pane.is_none() && self.editor.with_untracked(Option::is_some) {
            if !self.saving.get_untracked() {
                self.editor.set(None);
            }
        } else {
            self.pane.set(pane);
        }
    }
}

pub fn sheet(browser: Browser) -> impl Piece {
    let sheet = LibrarySheet {
        pane: browser.library,
        editor: Signal::new(None),
        saving: Signal::new(false),
    };
    watch(
        move || browser.library.get(),
        move |_, _| {
            sheet.editor.set(None);
            sheet.saving.set(false);
        },
    );
    cover(sheet, move |pane: &Pane| {
        library_page(browser, *pane, sheet)
    })
    .sheet()
}

/// The library sheet, laid out as Safari's: the pane's name as the title with Done beside it,
/// the Bookmarks / History switch across the top of the content, the search under it, the
/// lists inset grouped, and Edit or Clear in the bottom bar.
fn library_page(browser: Browser, pane: Pane, sheet: LibrarySheet) -> impl Piece {
    let selected = Signal::new(match pane {
        Pane::Bookmarks => 0usize,
        Pane::History => 1,
        Pane::Downloads => 2,
    });
    let query = Signal::new(String::new());
    let editing = Signal::new(false);
    let path = Signal::new(Vec::<String>::new());
    let close = move || browser.library.set(None);
    let editor = sheet.editor;
    let root = switch(
        move || editor.get(),
        move |item| match item {
            Some(bookmark) => bookmark_editor(bookmark, sheet).any(),
            None => library_lists(browser, selected, query, editing, editor),
        },
    )
    .grow(Dimension::Both);
    // Each pane keeps its own search and leaves editing.
    watch(
        move || selected.get(),
        move |_, _| {
            query.set(String::new());
            editing.set(false);
        },
    );
    let page = nav_stack(path, root.id(day::id!(library_page)))
        .title(move || match selected.get() {
            0 => res::str::bookmarks().format(),
            1 => res::str::history().format(),
            _ => res::str::downloads().format(),
        })
        .toolbar(move || {
            if !TOUCH || editor.with(Option::is_some) {
                return Vec::new();
            }
            let mut items = vec![
                toolbar_button(day::id!(library_done), res::str::done())
                    .placement(ToolbarPlacement::Primary)
                    .prominent()
                    .action(close),
            ];
            if selected.get() == 0 {
                let label = if editing.get() {
                    res::str::done()
                } else {
                    res::str::edit()
                };
                items.push(
                    toolbar_button(day::id!(library_edit), label)
                        .placement(ToolbarPlacement::Bottom)
                        .action(move || editing.update(|e| *e = !*e)),
                );
            } else if selected.get() == 1 {
                items.push(
                    toolbar_button(day::id!(clear_history), res::str::clear_history_button())
                        .placement(ToolbarPlacement::Bottom)
                        .action(choose_clear_range),
                );
            } else {
                items.push(
                    toolbar_button(day::id!(clear_downloads), res::str::clear_downloads())
                        .placement(ToolbarPlacement::Bottom)
                        .enabled(crate::downloads::any_finished)
                        .action(crate::downloads::clear),
                );
            }
            items
        });
    #[cfg(feature = "material")]
    let page = page.tweak(crate::native::settle_library_sheet);
    page.grow(Dimension::Both)
}

/// Safari's Clear History choices, as the platform's action sheet: the last hour, today,
/// today and yesterday, all history.
fn choose_clear_range() {
    day::task(async move {
        let picked = Alert::new(res::str::clear_history_prompt())
            .message(res::str::clear_history_message())
            .button(res::str::clear_last_hour(), ClearRange::LastHour)
            .button(res::str::clear_today(), ClearRange::Today)
            .button(res::str::clear_two_days(), ClearRange::TodayAndYesterday)
            .destructive(res::str::clear_all_history(), ClearRange::All)
            .sheet()
            .cancel(res::str::cancel())
            .present()
            .await;
        if let Some(range) = picked {
            settings::clear_history(range);
        }
    });
}

fn library_lists(
    browser: Browser,
    selected: Signal<usize>,
    query: Signal<String>,
    editing: Signal<bool>,
    editor: Signal<Option<Bookmark>>,
) -> AnyPiece {
    let close = move || browser.library.set(None);
    let lists = switch(
        move || selected.get(),
        move |pane| match pane {
            0 => bookmark_rows(browser, query, editing, editor).any(),
            1 => history_list(browser, query).any(),
            _ => crate::downloads::downloads_list(query).any(),
        },
    )
    .grow(Dimension::Both);
    let prompt = move || match selected.get() {
        0 => res::str::search_bookmarks().format(),
        1 => res::str::search_history().format(),
        _ => res::str::search_downloads().format(),
    };
    let switcher = picker(
        selected,
        [
            (0usize, res::str::bookmarks()),
            (1, res::str::history()),
            (2, res::str::downloads()),
        ],
    )
    .segmented()
    .grow(Dimension::Width)
    .id(day::id!(library_pane))
    .padding(Insets::new(
        Space::S.points(),
        Space::M.points(),
        0.0,
        Space::M.points(),
    ));
    if TOUCH {
        column((
            switcher,
            lists.searchable(Search::new(query).prompt(prompt)),
        ))
        .spacing(Space::S)
        .grow(Dimension::Both)
        .any()
    } else {
        // A desktop sheet has no bar of its own: Done and Clear sit beside the switch.
        column((
            row((
                switcher,
                when(
                    move || selected.get() == 1,
                    || {
                        button(res::str::clear_history_button())
                            .action(choose_clear_range)
                            .id(day::id!(clear_history))
                    },
                ),
                when(
                    move || selected.get() == 2,
                    || {
                        button(res::str::clear_downloads())
                            .enabled(crate::downloads::any_finished)
                            .action(crate::downloads::clear)
                            .id(day::id!(clear_downloads))
                    },
                ),
                button(res::str::done())
                    .prominent()
                    .action(close)
                    .id(day::id!(library_done)),
            ))
            .spacing(Space::S)
            .align(VAlign::Center),
            text_field(query)
                .placeholder(prompt)
                .a11y(move |a| a.label(prompt))
                .id(day::id!(library_search))
                .padding(Insets::new(0.0, Space::M.points(), 0.0, Space::M.points())),
            lists,
        ))
        .spacing(Space::S)
        .grow(Dimension::Both)
        .any()
    }
}

fn bookmark_editor(bookmark: &Bookmark, sheet: LibrarySheet) -> impl Piece {
    let LibrarySheet { editor, saving, .. } = sheet;
    let id = bookmark.id;
    let title = Signal::new(bookmark.title.clone());
    let address = Signal::new(bookmark.url.clone());
    let error = Signal::new(String::new());
    let cancel = move || sheet.write(None);
    let on_key = move |key: &day::KeyEvent| {
        if key.key == day::Key::Escape {
            cancel();
        }
    };
    watch(move || address.get(), move |_, _| error.set(String::new()));
    let save = move || {
        if saving.get_untracked() {
            return;
        }
        let Some(url) = address::bookmark_url(&address.get_untracked()) else {
            error.set(res::str::bookmark_invalid().format());
            return;
        };
        saving.set(true);
        let name = title.get_untracked();
        let result = store::write(move |db| store::edit_bookmark(db, id, &name, &url));
        day::task(async move {
            let result = result.await;
            changed();
            if error.try_get().is_none() {
                return;
            }
            saving.set(false);
            match result {
                Ok(true) => editor.set(None),
                Ok(false) => error.set(res::str::bookmark_duplicate().format()),
                Err(_) => error.set(res::str::bookmark_failed().format()),
            }
        });
    };
    scroll(
        column((
            label(res::str::edit_bookmark()).font(Font::Headline),
            label(res::str::bookmark_name()),
            text_field(title)
                .enabled(move || !saving.get())
                .on_submit(save)
                .on_key(on_key)
                .a11y(|a| a.label(res::str::bookmark_name()))
                .id(day::id!(bookmark_name)),
            label(res::str::bookmark_address()),
            text_field(address)
                .enabled(move || !saving.get())
                .input_purpose(InputPurpose::Url)
                .on_submit(save)
                .on_key(on_key)
                .a11y(|a| a.label(res::str::bookmark_address()))
                .id(day::id!(bookmark_address)),
            label(error).id(day::id!(bookmark_error)),
            row((
                button(res::str::cancel())
                    .enabled(move || !saving.get())
                    .action(cancel)
                    .id(day::id!(bookmark_cancel)),
                spacer(),
                button(res::str::save_bookmark())
                    .prominent()
                    .enabled(move || !saving.get())
                    .action(save)
                    .id(day::id!(bookmark_save)),
            ))
            .spacing(Space::M),
        ))
        .align(HAlign::Leading)
        .spacing(Space::M)
        .padding(Space::L)
        .grow(Dimension::Width),
    )
    .grow(Dimension::Both)
    .id(day::id!(bookmark_editor))
}

fn bookmark_rows(
    browser: Browser,
    query: Signal<String>,
    editing: Signal<bool>,
    editor: Signal<Option<Bookmark>>,
) -> impl Piece {
    let marks = bookmarks();
    let shown = move || {
        let q = query.get().to_lowercase();
        marks
            .get()
            .into_iter()
            .filter(|b| {
                q.is_empty()
                    || b.title.to_lowercase().contains(&q)
                    || b.url.to_lowercase().contains(&q)
            })
            .collect::<Vec<_>>()
    };
    let filtering = move || !query.get().trim().is_empty();
    zstack((
        list(
            items(shown, |b: &Bookmark| b.id),
            move |slot: ItemSlot<Bookmark, u64>| {
                let page = page_row(
                    move || slot.field(|b| b.title.clone()),
                    move || slot.field(|b| b.url.clone()),
                    None::<fn() -> String>,
                );
                // AppKit activates rows on double-click or Return. Observe
                // presses so the table still receives ordinary clicks and drags.
                #[cfg(feature = "appkit")]
                let page = page.on_pressed(move |down| {
                    if !down {
                        return;
                    }
                    let destination = crate::native::click_destination();
                    if destination != Destination::Current {
                        browser.open_address(&slot.get().url, destination);
                    }
                });
                row((
                    page.grow(Dimension::Width),
                    button(res::str::edit())
                        .plain()
                        .action(move || editor.set(Some(slot.get())))
                        .id_of(move || day::id!(bookmark_edit, slot.key())),
                ))
                .align(VAlign::Center)
                .spacing(Space::S)
                .context_menu(move || bookmark_menu(browser, slot.get(), editor))
                .id_of(move || day::id!(bookmark_row, slot.key()))
            },
        )
        .on_activate(move |id: u64| {
            if let Some(b) = untrack(|| marks.get()).into_iter().find(|b| b.id == id) {
                browser.open_address(&b.url, Destination::Current);
            }
        })
        .deletable(Delete::new(move |index| {
            if let Some(b) = untrack(shown).get(index) {
                remove_bookmark(b.id);
            }
        }))
        .reorderable(
            Reorder::new(move |from, to| {
                if let Some(b) = untrack(shown).get(from) {
                    move_bookmark(b.id, to);
                }
            })
            .enabled(move || !filtering()),
        )
        .editing(editing)
        .inset_grouped()
        .id(day::id!(bookmarks_list)),
        when(
            move || shown().is_empty(),
            move || {
                label(move || {
                    if filtering() {
                        res::str::no_matches().format()
                    } else {
                        res::str::bookmarks_empty().format()
                    }
                })
                .secondary()
                .aligned(Alignment::Center)
                .id(day::id!(bookmarks_empty))
            },
        ),
    ))
}

fn bookmark_menu(
    browser: Browser,
    b: Bookmark,
    editor: Signal<Option<Bookmark>>,
) -> Vec<MenuEntry> {
    let (url, id) = (b.url.clone(), b.id);
    let copy = b.url.clone();
    vec![
        menu_item(res::str::edit_bookmark()).action(move || editor.set(Some(b.clone()))),
        menu_item(res::str::open_in_new_tab()).action(move || {
            browser.open(
                &url,
                true,
                browser.current_untracked().is_some_and(|t| t.private),
                None,
            );
            browser.library.set(None);
        }),
        menu_item(res::str::copy_link()).action(move || {
            day_part_clipboard::set_text(&copy);
        }),
        menu_separator(),
        menu_item(res::str::remove_bookmark()).action(move || remove_bookmark(id)),
    ]
}

/// One history entry, flattened for the list with its day heading.
#[derive(Clone, PartialEq)]
struct Entry {
    page: HistoryPage,
    group: DayGroup,
}

fn history_list(browser: Browser, query: Signal<String>) -> impl Piece {
    let pages = history_pages(query);
    let entries = move || {
        let now = crate::now_ms();
        let offset = crate::utc_offset_secs();
        pages
            .get()
            .into_iter()
            .map(|page| Entry {
                group: history::day_group(page.last_visit, now, offset),
                page,
            })
            .collect::<Vec<_>>()
    };
    zstack((
        list(
            items(entries, |e: &Entry| e.page.id),
            move |slot: ItemSlot<Entry, u64>| {
                row((
                    page_row(
                        move || slot.field(|e| e.page.title.clone()),
                        move || slot.field(|e| e.page.url.clone()),
                        None::<fn() -> String>,
                    )
                    .grow(Dimension::Width),
                    // Without the platform's swipe actions, each row carries its own remove
                    // button, as Chrome's history does.
                    when(
                        move || capability(Cap::ListSwipeActions) == Support::Unsupported,
                        move || {
                            button(res::str::delete_history_item())
                                .icon(crate::res::vectors::xmark.symbol())
                                .icon_only()
                                .plain()
                                .action(move || delete_history(vec![slot.key()]))
                                .id(day::id!(history_remove, slot.key()))
                        },
                    ),
                ))
                .align(VAlign::Center)
                .context_menu(move || {
                    let e = slot.get();
                    let (url, id) = (e.page.url.clone(), e.page.id);
                    let copy = url.clone();
                    vec![
                        menu_item(res::str::open_in_new_tab()).action(move || {
                            browser.open(
                                &url,
                                true,
                                browser.current_untracked().is_some_and(|t| t.private),
                                None,
                            );
                            browser.library.set(None);
                        }),
                        menu_item(res::str::copy_link()).action(move || {
                            day_part_clipboard::set_text(&copy);
                        }),
                        menu_separator(),
                        menu_item(res::str::delete_history_item())
                            .action(move || delete_history(vec![id])),
                    ]
                })
                .id_of(move || day::id!(history_row, slot.key()))
            },
        )
        .sections(
            move |i| {
                untrack(entries)
                    .get(i)
                    .map(|e| e.group)
                    .unwrap_or(DayGroup::Today)
            },
            |slot: ItemSlot<Entry, u64>| {
                label(move || crate::format_day_group(slot.field(|e| e.group)))
                    .font(Font::Footnote)
                    .bold()
            },
        )
        .on_activate(move |id: u64| {
            if let Some(p) = untrack(|| pages.get()).into_iter().find(|p| p.id == id) {
                browser.load_in_current(&p.url, true);
            }
        })
        // Safari's swipe to delete, as a destructive trailing action: a full swipe removes
        // the page, and a day's heading goes with its last page.
        .swipe_trailing(move |i| {
            let id = untrack(entries).get(i).map(|e| e.page.id);
            vec![
                swipe_action(res::str::delete())
                    .destructive()
                    .symbol(crate::res::vectors::trash.symbol())
                    .action(move || {
                        if let Some(id) = id {
                            delete_history(vec![id]);
                        }
                    }),
            ]
        })
        .inset_grouped()
        .id(day::id!(history_list)),
        when(
            move || pages.with(Vec::is_empty),
            move || {
                label(move || {
                    if query.get().trim().is_empty() {
                        res::str::history_empty().format()
                    } else {
                        res::str::no_matches().format()
                    }
                })
                .secondary()
                .aligned(Alignment::Center)
                .id(day::id!(history_empty))
            },
        ),
    ))
    .grow(Dimension::Both)
}

/// A page in a list: its icon, title (or address) and address, and an optional trailing detail.
fn page_row<D: Fn() -> String + 'static>(
    title: impl Fn() -> String + 'static,
    url: impl Fn() -> String + Copy + 'static,
    detail: Option<D>,
) -> impl Piece {
    let shown_title = move || {
        let t = title();
        if t.trim().is_empty() {
            address::display(&url(), false)
        } else {
            t
        }
    };
    row((
        site_icon(url, 28.0),
        column((
            label(shown_title).single_line(),
            label(move || address::display(&url(), true))
                .font(Font::Caption)
                .secondary()
                .single_line(),
        ))
        .align(HAlign::Leading)
        .spacing(2.0)
        .grow(Dimension::Width),
        detail.map(|d| label(d).font(Font::Caption).secondary()),
    ))
    .spacing(Space::S)
    .padding(Insets::new(6.0, 4.0, 6.0, 4.0))
}
