// Copyright © The Daybrite Project
// SPDX-License-Identifier: GPL-2.0-or-later
//! The browser's chrome around the pages.
//!
//! On a computer or a tablet: a tab strip, then a toolbar with Back, Forward, the address field
//! and the page's actions, as Chrome, Brave and Vivaldi lay it out. On a phone, Safari's shape:
//! the page fills the screen, and the address field and the five buttons sit at the bottom
//! within reach of a thumb, with the tabs in a grid behind the tabs button. The pages are
//! one `document_tabs` host whatever the width, so a phone rotating or an iPad window resizing
//! changes the chrome and never reloads a page.

use std::rc::Rc;

use day::Key;
use day::prelude::*;
use day_piece_webview::{
    AuthRequest, AuthResponder, LinkPolicy, LoadErrorKind, WebProfile, web_view,
};
use netskip_model::address;
use netskip_model::complete::{Row, RowKind};

use crate::browser::private_supported;
use crate::browser::{
    Browser, Destination, Omnibox, PageError, PageErrorKind, Tab, is_blank, row_text,
};
use crate::library::{self, Pane};
use crate::native::AddressFieldLook;
use crate::{favicons, fixtures, page_actions, res, scripts, settings};

/// Whether the window is phone-narrow: Safari's bottom bar instead of the desktop toolbar.
/// A tracked read.
pub fn compact() -> bool {
    day::size_class().is_some_and(|c| {
        c.width == WidthClass::Compact || (c.height == HeightClass::Compact && TOUCH)
    })
}

/// A neutral shade over the window background: darker in light mode, lighter in dark mode, so
/// the address bar, the tab strip and the suggestion panel read as layers on every platform's
/// own background color.
pub const fn tone(light: f64, dark: f64) -> Ink {
    Ink::adaptive(
        Color::rgba(0.0, 0.0, 0.0, light),
        Color::rgba(1.0, 1.0, 1.0, dark),
    )
}

/// Phones and tablets, where a short landscape window still means a phone held sideways.
const TOUCH: bool = cfg!(any(
    target_os = "ios",
    target_os = "android",
    target_env = "ohos"
));

day::routes! {
    /// The full-screen tab grid.
    pub enum Overview {
        Tabs => "tabs",
    }
}

/// The window's content.
pub fn window(browser: Browser) -> impl Piece {
    let overview = Signal::new(None::<Overview>);
    watch(
        move || browser.overview.get(),
        move |open, _| overview.set(open.then_some(Overview::Tabs)),
    );
    // WinUI moves focus to the first text box when the tab search disappears.
    // Let that focus transfer settle, then return a loaded page to its resting
    // address. A new tab still needs the field ready for typing.
    #[cfg(feature = "winui")]
    watch(
        move || browser.overview.get(),
        move |open, before| {
            if !open && before == Some(&true) {
                day::task(async move {
                    day::sleep(0).await;
                    if browser.overview.try_get() == Some(false)
                        && browser.omnibox.focused.get_untracked()
                        && browser.current_untracked().is_some_and(|t| t.has_page())
                    {
                        browser.omnibox.end_editing(browser);
                    }
                });
            }
        },
    );
    watch(
        move || overview.get(),
        move |open, _| {
            if open.is_none() && browser.overview.get_untracked() {
                browser.overview.set(false);
            }
        },
    );
    zstack((
        // This view is only mounted while clearing. A blank or private tab has no
        // handle for the persistent profile. Keep the operation out of tab history.
        when(
            move || browser.clearing.get(),
            move || {
                let js = day_piece_webview::JsHandle::new();
                let started = Signal::new(false);
                // This signal belongs to this mount. A deadline from an earlier
                // attempt can't dismiss a later one.
                day::task(async move {
                    day::sleep(30_000).await;
                    if started.try_get().is_some() {
                        browser.finish_clearing(false);
                    }
                });
                // Some engines don't navigate when given their initial about:blank.
                web_view(Signal::new("data:text/html,".to_owned()))
                    .js(js)
                    .on_load(move || {
                        if started.get_untracked() {
                            return;
                        }
                        started.set(true);
                        day::task(async move {
                            let result = js.clear_data().await;
                            if let Err(e) = &result {
                                error!("clearing website data failed: {e}");
                            }
                            if started.try_get().is_some() {
                                browser.finish_clearing(result.is_ok());
                            }
                        });
                    })
                    .frame(1.0, 1.0)
                    .a11y(|a| a.hidden())
            },
        ),
        document_tabs(
            browser.tabs,
            res::str::new_tab(),
            res::str::close_tab(),
            move |key: &String| browser.tab(key).map(|t| t.label()).unwrap_or_default(),
            move |key: &String| tab_content(browser, key.clone()),
        )
        .native(|| false)
        .on_new(move || browser.new_tab(false))
        .on_close(move |key: String| browser.close(&key))
        .chrome(move |_actions| {
            // As in Safari, the tab bar appears once a second tab opens.
            when(
                move || !compact() && browser.tabs.keys().len() > 1,
                move || tab_strip(browser),
            )
        })
        .layout(move |strip, content| {
            column((
                // Safari's order: the toolbar, then the tab bar beneath it. On a phone, the bar
                // above the page when it has one (Chrome's, or Safari's moved to the top).
                when(move || !compact(), move || toolbar(browser)),
                when(
                    move || compact() && address_on_top(),
                    move || phone_top(browser),
                ),
                strip,
                zstack((
                    content,
                    when(
                        move || browser.omnibox.showing(),
                        move || suggestions(browser),
                    ),
                ))
                .grow(Dimension::Both),
                when(
                    move || browser.current().is_some_and(|t| t.find.open.get()),
                    move || find_bar(browser),
                ),
                // Find in page takes the bottom of a phone's window to itself, as in Safari.
                when(
                    move || {
                        compact()
                            && !(CHROME_LAYOUT && address_on_top())
                            && !browser.current().is_some_and(|t| t.find.open.get())
                    },
                    move || phone_bottom(browser),
                ),
            ))
        })
        .strip_id(day::id!(tabs))
        .grow(Dimension::Both),
        cover(overview, move |_| overview_page(browser)).background(|_| SystemColor::Background),
        library::sheet(browser),
        cover(browser.sign_in, move |_: &SignIn| sign_in_page(browser)).sheet(),
    ))
    .grow(Dimension::Both)
    // Chrome's Back on a phone: the system back goes back in the page's history while the tab
    // can, and leaves the app once it cannot. Covers (the tab grid, the library) close first.
    .on_system_back(
        move || browser.current().is_some_and(|t| t.can_go_back()),
        move || {
            if let Some(t) = browser.current_untracked() {
                t.go_back();
            }
        },
    )
}

/// One tab's document: its web view, with the start page over it when the tab has none.
fn tab_content(browser: Browser, key: String) -> impl Piece {
    let tab = browser.make_tab(&key);
    zstack((
        when(move || tab.has_view.get(), move || page_view(browser, tab)),
        // Over whatever the engine shows for a load that failed.
        when(
            move || tab.error.with(Option::is_some) && !tab.start.get(),
            move || error_page(tab),
        ),
        when(
            move || tab.start.get(),
            move || library::start_page(browser, tab),
        ),
    ))
    .grow(Dimension::Both)
}

day::routes! {
    /// The sheet that asks for a server's name and password.
    pub enum SignIn {
        Server => "sign-in",
    }
}

thread_local! {
    /// The sign-in the sheet is answering, with a number that tells one request from the next.
    /// Dropping the responder cancels the sign-in.
    static SIGN_IN: std::cell::RefCell<Option<(u64, AuthResponder)>> = const { std::cell::RefCell::new(None) };
    static SIGN_IN_SERIAL: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// A server asks for a name and password: show the sheet. A second request while one is
/// showing takes its place, and the first is canceled.
fn ask_sign_in(browser: Browser, request: AuthRequest, responder: AuthResponder) {
    let serial = SIGN_IN_SERIAL.with(|n| n.replace(n.get() + 1) + 1);
    SIGN_IN.with(|slot| *slot.borrow_mut() = Some((serial, responder)));
    browser.sign_in_request.set(Some(request));
    browser.sign_in.set(Some(SignIn::Server));
}

/// The sign-in sheet: who is asking, the two fields, and Cancel beside Sign In.
fn sign_in_page(browser: Browser) -> impl Piece {
    let user = Signal::new(String::new());
    let password = Signal::new(String::new());
    let request = browser.sign_in_request.get_untracked();
    let host = request.as_ref().map(|r| r.host.clone()).unwrap_or_default();
    let failed = request.as_ref().is_some_and(|r| r.failures > 0);
    // The request this sheet was built for. A server that refuses an answer asks again, and
    // that request's sheet may be up before this one has finished closing.
    let serial = SIGN_IN_SERIAL.with(std::cell::Cell::get);
    let take = move || {
        SIGN_IN.with(|slot| {
            let mut slot = slot.borrow_mut();
            match slot.as_ref() {
                Some((current, _)) if *current == serial => slot.take().map(|(_, r)| r),
                _ => None,
            }
        })
    };
    let submit = move || {
        if let Some(responder) = take() {
            responder.sign_in(user.get_untracked(), password.get_untracked());
        }
        browser.sign_in.set(None);
    };
    // Closing the sheet any other way (Cancel, a swipe, the system back) cancels the sign-in.
    day::reactive::Scope::current().on_cleanup(move || {
        if let Some(responder) = take() {
            responder.cancel();
        }
    });
    column((
        label(res::str::sign_in_title())
            .font(Font::Title3)
            .bold()
            .a11y(|a| a.role(Role::Heading(1))),
        label(res::str::sign_in_message(host))
            .secondary()
            .id(day::id!(sign_in_message)),
        when(
            move || failed,
            || {
                label(res::str::sign_in_failed())
                    .color(Color::hex(0xd13b2e))
                    .id(day::id!(sign_in_failed))
            },
        ),
        text_field(user)
            .placeholder(res::str::user_name())
            .a11y(|a| a.label(res::str::user_name()))
            .id(day::id!(sign_in_user)),
        secure_field(password)
            .placeholder(res::str::password())
            .on_submit(submit)
            .a11y(|a| a.label(res::str::password()))
            .id(day::id!(sign_in_password)),
        row((
            button(res::str::cancel())
                .action(move || browser.sign_in.set(None))
                .id(day::id!(sign_in_cancel)),
            button(res::str::sign_in())
                .prominent()
                .action(submit)
                .id(day::id!(sign_in_submit)),
        ))
        .spacing(Space::M)
        .aligned(Alignment::Trailing),
    ))
    .spacing(Space::M)
    .align(HAlign::Leading)
    .padding(Space::L)
    .grow(Dimension::Width)
    .aligned(Alignment::Top)
    .id(day::id!(sign_in_page))
}

/// A link that leaves for another app. The system's own apps (mail, phone, maps, the store)
/// open at once; for any other, the user is asked first, so a page cannot start an app
/// unannounced.
fn app_link(tab: Tab, url: &str) -> LinkPolicy {
    if address::opens_without_asking(url) {
        return LinkPolicy::OpenSystem;
    }
    let url = url.to_string();
    day::task(async move {
        let open = confirm(res::str::open_app_title())
            .message(res::str::open_app_message(address::display(&url, true)))
            .confirm_label(res::str::open())
            .await;
        if open && let Some(fallback) = day_piece_webview::open_app_link(&url) {
            // No app takes the link, and it names a web page to show instead.
            tab.load(&fallback);
        }
    });
    LinkPolicy::Ignore
}

/// What an error page says: its title and its explanation, which names the server where one
/// is known.
fn error_text(error: &PageError) -> (String, String) {
    let host = url::Url::parse(&error.url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_else(|| address::display(&error.url, false));
    let (title, message) = match error.kind {
        PageErrorKind::Crashed => (
            res::str::error_crashed_title().format(),
            res::str::error_crashed_message().format(),
        ),
        PageErrorKind::Load(LoadErrorKind::Offline) => (
            res::str::error_offline_title().format(),
            res::str::error_offline_message().format(),
        ),
        PageErrorKind::Load(LoadErrorKind::HostNotFound) => (
            res::str::error_host_title().format(),
            res::str::error_host_message(host).format(),
        ),
        PageErrorKind::Load(LoadErrorKind::Timeout) => (
            res::str::error_timeout_title().format(),
            res::str::error_timeout_message(host).format(),
        ),
        PageErrorKind::Load(LoadErrorKind::Certificate) => (
            res::str::error_certificate_title().format(),
            res::str::error_certificate_message(host).format(),
        ),
        PageErrorKind::Load(LoadErrorKind::Secure) => (
            res::str::error_secure_title().format(),
            res::str::error_secure_message(host).format(),
        ),
        PageErrorKind::Load(LoadErrorKind::Connection) => (
            res::str::error_connection_title().format(),
            res::str::error_connection_message(host).format(),
        ),
        PageErrorKind::Load(LoadErrorKind::Unsupported | LoadErrorKind::Other) => (
            res::str::error_other_title().format(),
            res::str::error_other_message(host).format(),
        ),
    };
    (title, message)
}

/// The page a tab shows when its page did not load: what went wrong, and Try Again. A
/// certificate failure must never grant an exception to other tabs or later requests.
fn error_page(tab: Tab) -> impl Piece {
    let text = move || tab.error.get().as_ref().map(error_text).unwrap_or_default();
    let certificate = move || {
        tab.error.with(|e| {
            e.as_ref()
                .is_some_and(|e| e.kind == PageErrorKind::Load(LoadErrorKind::Certificate))
        })
    };
    scroll(
        column((
            label(move || text().0)
                .font(Font::Title2)
                .bold()
                .a11y(|a| a.role(Role::Heading(1)))
                .id(day::id!(error_title, tab.id)),
            label(move || text().1)
                .secondary()
                .id(day::id!(error_message, tab.id)),
            row((
                when(certificate, move || {
                    button(res::str::back())
                        .action(move || {
                            if tab.can_go_back() {
                                tab.go_back();
                            } else {
                                tab.start.set(true);
                            }
                        })
                        .id(day::id!(error_back, tab.id))
                }),
                button(res::str::try_again())
                    .prominent()
                    .action(move || tab.retry())
                    .id(day::id!(error_retry, tab.id)),
            ))
            .spacing(Space::M),
        ))
        .spacing(Space::M)
        .align(HAlign::Leading)
        .padding(Space::XL)
        .max_width(560.0)
        .grow(Dimension::Width),
    )
    .grow(Dimension::Both)
    .background(SystemColor::Background)
    .id(day::id!(error_page, tab.id))
}

/// The tab's web view, in the tab's own profile, wired to its commands.
fn page_view(browser: Browser, tab: Tab) -> impl Piece {
    let view = match fixtures::provider() {
        Some(provider) => web_view(tab.location).resources(provider),
        None => web_view(tab.location),
    };
    let profile = if tab.private {
        WebProfile::private(format!("netskip-private-{}", tab.id))
    } else {
        WebProfile::default()
    };
    // Content blocking: a request filter where the engine asks about each request, the rule
    // lists for the site's level on WebKit, and element hiding everywhere.
    let view = match crate::adblock::filter() {
        Some(filter) => view.request_filter(filter),
        None => view,
    };
    view.profile(profile)
        .content_rules(move || crate::adblock::content_rules(&tab.url()))
        .on_content_rules_error(|e| warn!("content rules rejected: {e:?}"))
        .user_script(crate::adblock::cosmetic_script())
        .on_script_message(
            crate::adblock::SCRIPT_CHANNEL,
            crate::adblock::script_message,
        )
        .on_blocked(move |loads| crate::adblock::note_blocked(tab.blocked, loads))
        .go(tab.go)
        .back(tab.back)
        .forward(tab.forward)
        .reload(tab.reload)
        .force_reload(tab.force_reload)
        .stop(tab.stop)
        .js(tab.js)
        .page_state(tab.page)
        .scroll_state(tab.scroll)
        .zoom(move || tab.zoom.get() as f64 / 100.0)
        .desktop_mode(tab.desktop)
        .javascript(move || settings::JAVASCRIPT.get())
        .on_load(move || browser.loaded(tab))
        .on_load_error(move |error| browser.load_failed(tab, error))
        .on_renderer_gone(move |_| browser.renderer_gone(tab))
        // A dialog names the site that asked: its real address, also for a fixture page.
        .on_dialog(|mut request, responder| {
            request.url = fixtures::to_logical(&request.url);
            day_piece_webview::present_dialog(request, responder);
        })
        .on_media_request(page_actions::media_policy(browser, tab))
        .on_auth(move |request, responder| ask_sign_in(browser, request, responder))
        .on_download(move |request, responder| {
            crate::downloads::offer(browser, tab.private, request, responder)
        })
        .on_app_link(move |url| app_link(tab, url))
        // Sites see a browser, not an app's embedded view; Settings can make it another.
        .user_agent(untrack(settings::user_agent))
        // Safari's swipes from the screen's edges, back and forward through the tab's pages.
        .swipe_navigation(true)
        .on_new_tab(
            res::str::open_in_new_tab(),
            res::str::open_in_background_tab(),
            move |req| browser.open_from_page(tab, &req.url, req.background),
        )
        .web_context_menu(page_actions::context_items(), move |choice| {
            page_actions::context_action(browser, tab, choice);
        })
        .id(day::id!(page, tab.id))
        .grow(Dimension::Both)
}

// ---------------------------------------------------------------------------------------------
// Shared pieces
// ---------------------------------------------------------------------------------------------

/// A site's icon: its favicon, or a monogram on the site's own color. Decorative: every place
/// that shows it names the site beside it.
pub fn site_icon(url: impl Fn() -> String + Copy + 'static, size: f64) -> impl Piece {
    switch(
        move || favicons::for_url(&url()),
        move |icon| match icon {
            Some(icon) => image(icon.0.to_vec())
                .a11y(|a| a.decorative())
                .frame(size * 0.7, size * 0.7)
                .aligned(Alignment::Center)
                .frame(size, size)
                .background(SystemColor::Surface)
                .corner_radius(size * 0.22)
                .any(),
            None => label(move || address::monogram(&url()))
                .font(Font::System(size * 0.45))
                .bold()
                .color(Color::WHITE)
                .a11y(|a| a.decorative())
                .aligned(Alignment::Center)
                .frame(size, size)
                .background(move || {
                    Color::hsl(f64::from(address::monogram_hue(&url())), 0.55, 0.48)
                })
                .corner_radius(size * 0.22)
                .any(),
        },
    )
}

/// The small icon in a tab's strip entry: its favicon, the private glyph, or a monogram. Only
/// the private glyph says something the tab's title beside it does not.
fn tab_icon(tab: Tab, size: f64) -> impl Piece {
    switch(
        move || (tab.icon.get(), tab.has_page(), tab.private),
        move |(icon, page, private)| match (icon, page, private) {
            (_, _, true) => vector(res::vectors::incognito)
                .tint(SystemColor::SecondaryText)
                .a11y(|a| a.label(res::str::private_tab()))
                .frame(size, size)
                .any(),
            (Some(icon), true, false) => image(icon.0.to_vec())
                .a11y(|a| a.decorative())
                .frame(size, size)
                .any(),
            (_, false, false) => vector(res::vectors::globe)
                .tint(SystemColor::SecondaryText)
                .a11y(|a| a.decorative())
                .frame(size, size)
                .any(),
            (None, true, false) => label(move || address::monogram(&tab.url()))
                .font(Font::System(size * 0.6))
                .bold()
                .color(Color::WHITE)
                .a11y(|a| a.decorative())
                .aligned(Alignment::Center)
                .frame(size, size)
                .background(move || {
                    Color::hsl(f64::from(address::monogram_hue(&tab.url())), 0.55, 0.48)
                })
                .corner_radius(size * 0.25)
                .any(),
        },
    )
}

// The field and the completion panel share the same horizontal bounds.
const ADDRESS_MAX: f64 = 820.0;
const BAR_SIDE: f64 = 10.0;
const TOOL_SIDE: f64 = if cfg!(feature = "uikit") {
    44.0
} else if TOUCH {
    48.0
} else if cfg!(feature = "gtk") {
    36.0
} else {
    32.0
};
const TOOL_GAP: f64 = if cfg!(any(feature = "gtk", feature = "qt")) {
    4.0
} else {
    2.0
};
// These native inputs draw their own frame and focus treatment. A second
// rounded surface around the entire row makes the field look double-boxed.
const NATIVE_FRAME: bool = cfg!(any(feature = "qt", feature = "winui", feature = "arkui"));

/// Keep the symbol size separate from the pointer or touch target.
trait ToolbarLook: Sized {
    fn toolbar_glyph(self) -> Self;
    fn toolbar_slot(self) -> Self;
    fn accessory_slot(self) -> Self;
}

impl<P: Piece> ToolbarLook for Decorated<P> {
    fn toolbar_glyph(self) -> Self {
        #[cfg(feature = "appkit")]
        {
            self.tweak(crate::native::toolbar_symbol(16.0))
        }
        #[cfg(not(feature = "appkit"))]
        {
            self
        }
    }

    fn toolbar_slot(self) -> Self {
        self.toolbar_glyph().frame(TOOL_SIDE, TOOL_SIDE)
    }

    fn accessory_slot(self) -> Self {
        #[cfg(feature = "appkit")]
        let button = self.tweak(crate::native::toolbar_symbol(13.0));
        #[cfg(not(feature = "appkit"))]
        let button = self;
        let side = if TOUCH {
            40.0
        } else if cfg!(feature = "appkit") {
            24.0
        } else {
            TOOL_SIDE
        };
        button.frame(side, side)
    }
}

/// Use SF Symbols and Fluent glyphs where available. For example, the Qt
/// theme's "tabs" symbol means New Tab, so keep the overlapping squares there.
fn tool_glyph(
    text: LocalizedText,
    symbol: day::ImageName,
    glyph: VectorName,
    action: impl Fn() + 'static,
) -> impl Piece {
    let control = button(text);
    let control = if cfg!(any(
        feature = "appkit",
        feature = "uikit",
        feature = "winui"
    )) {
        control.icon(symbol)
    } else {
        control.image(glyph)
    };
    control.icon_only().plain().action(action)
}

/// The thin progress line: the accent color across the share of the load done.
fn progress_line(browser: Browser, height: f64) -> impl Piece {
    canvas(move |d, size| {
        let Some(tab) = browser.current() else {
            return;
        };
        let p = tab.progress.get();
        if !p.visible {
            return;
        }
        let w = size.width * p.value.clamp(0.0, 1.0);
        d.fill(
            Shape::Rect(Rect::new(0.0, 0.0, w, size.height)),
            SystemColor::Accent,
        );
    })
    .height(height)
    .grow(Dimension::Width)
    .a11y(|a| a.hidden())
    .id(day::id!(progress))
}

// ---------------------------------------------------------------------------------------------
// The address field
// ---------------------------------------------------------------------------------------------

/// The field's text binding: typing goes through the omnibox, which completes and suggests.
#[derive(Clone)]
struct AddressText(Browser);

impl Binding<String> for AddressText {
    fn read(&self) -> String {
        self.0.omnibox.text.get()
    }
    fn peek(&self) -> String {
        self.0.omnibox.text.get_untracked()
    }
    fn write(&self, v: String) {
        let browser = self.0;
        browser.omnibox.edited(browser, v);
    }
}

/// The address field, with the lock (or magnifier) before it and Reload or Clear after it.
/// The address text field itself, shared by the desktop toolbar and the phones' bars: the
/// omnibox's text, completion selection, arrow keys and focus.
fn address_input(browser: Browser) -> impl Piece {
    let omnibox = browser.omnibox;
    // The field shows the page's site at rest and the whole address while editing.
    watch(
        move || (Omnibox::resting_text(browser), omnibox.focused.get()),
        move |(rest, focused), _| {
            if !*focused {
                omnibox.text.set(rest.clone());
            }
        },
    );
    watch(
        move || omnibox.focused.get(),
        move |focused, previous| {
            if *focused && previous == Some(&false) {
                omnibox.begin_editing(browser);
            } else if !*focused && previous == Some(&true) {
                omnibox.end_editing(browser);
            }
        },
    );
    text_field(AddressText(browser))
        .placeholder(move || {
            let engine = settings::engine();
            res::str::address_placeholder(settings::engine_name(&engine)).format()
        })
        .input_purpose(InputPurpose::Url)
        .submit_label(SubmitLabel::Go)
        .on_submit(move || omnibox.submit(browser, Destination::Current))
        .select(omnibox.select_seq, move || {
            let (start, end) = omnibox.selection.get_untracked();
            start..end
        })
        .on_key(move |key| match key.key {
            Key::ArrowUp => {
                omnibox.arrow(false);
            }
            Key::ArrowDown => {
                omnibox.arrow(true);
            }
            Key::Escape => omnibox.escape(browser),
            _ => {}
        })
        .focused(omnibox.focused)
        .frameless()
        .a11y(|a| a.label(res::str::address_field()))
        .id(day::id!(address))
        // Day measures an AppKit text field at a minimum of 22 pt including
        // its bezel. The borderless cell draws its 16 pt line at the top.
        .apply_if(cfg!(feature = "appkit"), |field| field.height(16.0))
        .grow(Dimension::Width)
}

/// Reserve the same space for the two glyphs. The magnifier has more
/// whitespace in its view box, so it needs a larger drawing size.
fn address_indicator(browser: Browser) -> impl Piece {
    let omnibox = browser.omnibox;
    let secure = move || browser.current().is_some_and(|t| t.secure());
    let size = if TOUCH { 20.0 } else { 18.0 };
    switch(
        move || (omnibox.focused.get(), secure()),
        move |(editing, secure)| match (editing, secure) {
            (false, true) => vector(res::vectors::lock)
                .tint(SystemColor::SecondaryText)
                .frame(size - 3.0, size - 3.0)
                .a11y(|a| a.label(res::str::secure_connection()))
                .id(day::id!(address_lock))
                .any(),
            _ => vector(res::vectors::search)
                .tint(SystemColor::SecondaryText)
                .frame(size, size)
                .a11y(|a| a.hidden())
                .id(day::id!(address_search))
                .any(),
        },
    )
    .aligned(Alignment::Center)
    .frame(size, size)
}

fn address_field(browser: Browser) -> impl Piece {
    let omnibox = browser.omnibox;
    let field = address_input(browser);
    let trailing = switch(
        move || {
            let editing = omnibox.focused.get();
            let has_text = !omnibox.text.with(String::is_empty);
            let page = browser.current().is_some_and(|t| t.has_page());
            let loading = browser.current().is_some_and(|t| t.loading());
            (editing && has_text, !editing && page, loading)
        },
        move |(clear, reload, loading)| {
            if *clear {
                button(res::str::clear_text())
                    .icon(crate::res::vectors::xmark.symbol())
                    .icon_only()
                    .plain()
                    .action(move || omnibox.edited(browser, String::new()))
                    .id(day::id!(address_clear))
                    .accessory_slot()
                    .any()
            } else if *reload {
                button(if *loading {
                    res::str::stop_loading()
                } else {
                    res::str::reload()
                })
                .icon(if *loading {
                    crate::res::vectors::xmark.symbol()
                } else {
                    crate::res::vectors::arrow_clockwise.symbol()
                })
                .icon_only()
                .plain()
                .action(move || {
                    if let Some(t) = browser.current_untracked() {
                        t.reload_or_stop();
                    }
                })
                .id(day::id!(reload))
                .accessory_slot()
                .any()
            } else {
                spacer().width(0.0).any()
            }
        },
    );
    row((address_indicator(browser), field, trailing))
        .spacing(6.0)
        .align(VAlign::Center)
        .apply_if(!NATIVE_FRAME, |bar| {
            // Keep the bar at the same height when Clear or Reload disappears.
            let (height, inset, radius) = if TOUCH {
                (40.0, 0.0, if CHROME_LAYOUT { 20.0 } else { 12.0 })
            } else if cfg!(feature = "gtk") {
                (36.0, 0.0, 10.0)
            } else {
                (24.0, 4.0, 10.0)
            };
            bar.height(height)
                .padding(Insets::new(inset, 10.0, inset, 6.0))
                .background(tone(0.06, 0.09))
                .corner_radius(radius)
        })
        .overlay_aligned(
            Alignment::Bottom,
            progress_line(browser, 2.5).padding(Insets::new(0.0, 8.0, 0.0, 8.0)),
        )
        .id(day::id!(address_bar))
}

// ---------------------------------------------------------------------------------------------
// Desktop and tablet
// ---------------------------------------------------------------------------------------------

/// The tab strip: one entry per tab with its icon, title and close button, then New Tab.
fn tab_strip(browser: Browser) -> impl Piece {
    row((row((each(
        items(move || browser.tabs.keys(), |k: &String| k.clone()),
        move |slot: ItemSlot<String, String>| {
            // The strip builds before a new tab's document registers its state.
            let key = slot.key();
            keyed(
                move || browser.tab(&key).map(|t| t.id),
                move |id: &u64| tab_chip(browser, id.to_string()),
            )
        },
    ),))
    .spacing(4.0)
    .fit(RowFit::Scroll)
    .a11y(|a| a.role(Role::TabList))
    .height(36.0)
    .grow(Dimension::Width),))
    .spacing(4.0)
    .align(VAlign::Center)
    .padding(Insets::new(6.0, 8.0, 4.0, 8.0))
    .background(Ink::adaptive(
        Color::rgba(0.0, 0.0, 0.0, 0.07),
        Color::rgba(0.0, 0.0, 0.0, 0.35),
    ))
    .id(day::id!(tab_strip))
}

fn tab_chip(browser: Browser, key: String) -> impl Piece {
    let id: u64 = key.parse().unwrap_or_default();
    let selected = move || browser.tabs.selected().and_then(|k| k.parse().ok()) == Some(id);
    let pointer = InteractionState::new();
    let Some(t) = untrack(|| browser.tab(&key)) else {
        return spacer().width(0.0).any();
    };
    // Safari's tab: the close button at the leading edge while the pointer is over the tab,
    // the icon and title centered in what remains.
    let close = switch(
        move || pointer.hovered(),
        move |shown| {
            if *shown {
                vector(res::vectors::close)
                    .tint(SystemColor::SecondaryText)
                    .frame(14.0, 14.0)
                    .padding(3.0)
                    .on_tap(move || close_clicked(browser, &id.to_string()))
                    .a11y(|a| a.role(Role::Button).label(res::str::close_tab()))
                    .id(day::id!(tab_close, id))
                    .any()
            } else {
                spacer().frame(20.0, 20.0).any()
            }
        },
    );
    row((
        close,
        row((
            tab_icon(t, 16.0),
            label(move || t.label())
                .font(Font::Subheadline)
                .single_line(),
        ))
        .spacing(6.0)
        .align(VAlign::Center)
        .aligned(Alignment::Center)
        .grow(Dimension::Width),
        spacer().frame(20.0, 20.0),
    ))
    .spacing(4.0)
    .align(VAlign::Center)
    .padding(Insets::new(4.0, 6.0, 4.0, 6.0))
    .min_width(140.0)
    .height(30.0)
    .background(move || {
        if selected() {
            Ink::adaptive(Color::WHITE, Color::rgba(1.0, 1.0, 1.0, 0.10))
        } else if pointer.hovered() {
            tone(0.05, 0.05)
        } else {
            Ink::CLEAR
        }
    })
    .corner_radius(7.0)
    .interaction(pointer)
    .on_tap(move || {
        browser.select(&id.to_string());
    })
    .context_menu(move || tab_menu(browser, id.to_string()))
    .a11y(move |a| {
        a.role(Role::Tab)
            .label(move || t.label())
            .value(move || private_note(t))
            .selected(selected)
    })
    .id(day::id!(tab, id))
    .grow(Dimension::Width)
    .any()
}

fn close_clicked(browser: Browser, key: &str) {
    if crate::native::option_click() {
        browser.close_others(key);
    } else {
        browser.close(key);
    }
}

fn tab_menu(browser: Browser, key: String) -> Vec<MenuEntry> {
    let (k1, k2, k3) = (key.clone(), key.clone(), key.clone());
    vec![
        menu_item(res::str::duplicate_tab()).action(move || browser.duplicate(&k1)),
        menu_separator(),
        menu_item(res::str::close_tab()).action(move || browser.close(&k2)),
        menu_item(res::str::close_other_tabs()).action(move || browser.close_others(&k3)),
        menu_item(res::str::reopen_closed_tab())
            .enabled(move || browser.has_closed())
            .action(move || browser.reopen_closed()),
    ]
}

/// The toolbar above the pages on a computer or a tablet.
fn toolbar(browser: Browser) -> impl Piece {
    let marks = library::bookmarks();
    let current = move || browser.current();
    row((
        button(res::str::back())
            .icon(crate::res::vectors::chevron_backward.symbol())
            .icon_only()
            .plain()
            .enabled(move || current().is_some_and(|t| t.can_go_back()))
            .action(move || {
                if let Some(t) = browser.current_untracked() {
                    t.go_back();
                }
            })
            .id(day::id!(back))
            .toolbar_slot(),
        button(res::str::forward())
            .icon(crate::res::vectors::chevron_forward.symbol())
            .icon_only()
            .plain()
            .enabled(move || current().is_some_and(|t| t.can_go_forward()))
            .action(move || {
                if let Some(t) = browser.current_untracked() {
                    t.go_forward();
                }
            })
            .id(day::id!(forward))
            .toolbar_slot(),
        button(res::str::home())
            .icon(crate::res::vectors::house.symbol())
            .icon_only()
            .plain()
            .action(move || browser.go_home())
            .id(day::id!(home))
            .toolbar_slot(),
        address_field(browser)
            .max_width(ADDRESS_MAX)
            .aligned(Alignment::Center)
            .grow(Dimension::Width),
        button(move || {
            let on = current().is_some_and(|t| library::is_bookmarked(marks, &t.url()));
            if on {
                res::str::remove_bookmark().format()
            } else {
                res::str::add_bookmark().format()
            }
        })
        .icon(move || {
            if current().is_some_and(|t| library::is_bookmarked(marks, &t.url())) {
                crate::res::vectors::star.symbol()
            } else {
                crate::res::vectors::bookmark.symbol()
            }
        })
        .icon_only()
        .plain()
        .enabled(move || current().is_some_and(|t| t.has_page()))
        .action(move || bookmark_current(browser))
        .id(day::id!(bookmark))
        .toolbar_slot(),
        button(res::str::share())
            .icon(crate::res::vectors::square_and_arrow_up.symbol())
            .icon_only()
            .plain()
            .enabled(move || {
                current().is_some_and(|t| t.has_page())
                    && day::share_support() != Support::Unsupported
            })
            .action(move || share_current(browser))
            .id(day::id!(share))
            .toolbar_slot(),
        tool_glyph(
            res::str::show_library(),
            crate::res::vectors::book.symbol(),
            res::vectors::bookmarks,
            move || browser.library.set(Some(Pane::Bookmarks)),
        )
        .id(day::id!(library))
        .toolbar_slot(),
        button(res::str::new_tab())
            .icon(crate::res::vectors::plus.symbol())
            .icon_only()
            .plain()
            .action(move || browser.new_tab(false))
            .id(day::id!(tab_new))
            .toolbar_slot(),
        tool_glyph(
            res::str::show_all_tabs(),
            crate::res::vectors::square_on_square.symbol(),
            res::vectors::tabs,
            move || browser.show_overview(),
        )
        .id(day::id!(tabs_button))
        .toolbar_slot(),
        menu_button(res::str::more(), move || page_menu(browser))
            .icon(crate::res::vectors::ellipsis.symbol())
            .icon_only()
            .plain()
            .id(day::id!(more))
            .toolbar_slot(),
    ))
    .spacing(TOOL_GAP)
    .align(VAlign::Center)
    .padding(Insets::new(6.0, BAR_SIDE, 6.0, BAR_SIDE))
    .background(SystemColor::Background)
    .id(day::id!(toolbar))
}

/// Bookmark the selected tab's page, or remove its bookmark.
pub fn bookmark_current(browser: Browser) {
    if let Some(t) = browser.current_untracked()
        && t.has_page()
    {
        let url = t.url_untracked();
        let reported = t.title.get_untracked();
        let js = t.js;
        // The title comes from the page itself: the engine's report of a new page's title can
        // trail its address, and a page bookmarked just as it loaded took the title of the page
        // before it. The tab's title stands in where the page cannot be asked.
        day::task(async move {
            let title = js
                .eval("document.title")
                .await
                .ok()
                .and_then(|json| serde_json::from_str::<String>(&json).ok())
                .filter(|title| !title.trim().is_empty())
                .unwrap_or(reported);
            library::toggle_bookmark(url, title);
        });
    }
}

/// Share the selected tab's page through the system share sheet, which also carries Safari's
/// page actions where the platform's sheet can (Add Bookmark, Find on Page).
pub fn share_current(browser: Browser) {
    if let Some(t) = browser.current_untracked()
        && t.has_page()
    {
        let url = t.url_untracked();
        let marked = library::is_bookmarked(library::bookmarks(), &url);
        let bookmark = if marked {
            share_action(res::str::remove_bookmark())
        } else {
            share_action(res::str::add_bookmark())
        };
        let _ = day::Share::url(url)
            .title(t.title.get_untracked())
            .action(
                bookmark
                    .symbol(crate::res::vectors::bookmark.symbol())
                    .action(move || bookmark_current(browser)),
            )
            .action(
                share_action(res::str::find_on_page())
                    .symbol(crate::res::vectors::magnifyingglass.symbol())
                    .action(move || open_find(browser)),
            )
            .anchor(day::id!(share))
            .present();
    }
}

/// Open find in page on the selected tab.
pub fn open_find(browser: Browser) {
    if let Some(t) = browser.current_untracked()
        && t.has_page()
    {
        t.find.open.set(true);
    }
}

/// The page menu (⋯): find, zoom, copy the link, settings.
fn page_menu(browser: Browser) -> Vec<MenuEntry> {
    let has_page = move || browser.current().is_some_and(|t| t.has_page());
    let mut entries = vec![
        menu_item(res::str::new_tab())
            .id(day::id!(more_new_tab))
            .action(move || browser.new_tab(false)),
        menu_item(res::str::new_private_tab())
            .enabled(private_supported)
            .id(day::id!(more_private_tab))
            .action(move || browser.new_tab(true)),
        menu_separator(),
        menu_item(res::str::find_on_page())
            .id(day::id!(more_find))
            .enabled(has_page)
            .action(move || open_find(browser)),
        menu_item(res::str::zoom_in())
            .id(day::id!(more_zoom_in))
            .enabled(has_page)
            .action(move || zoom(browser, 1)),
        menu_item(res::str::zoom_out())
            .id(day::id!(more_zoom_out))
            .enabled(has_page)
            .action(move || zoom(browser, -1)),
        menu_item(move || {
            let z = browser.current().map(|t| t.zoom.get()).unwrap_or(100);
            res::str::actual_size_percent(z).format()
        })
        .id(day::id!(more_zoom_reset))
        .enabled(has_page)
        .action(move || zoom(browser, 0)),
        menu_separator(),
        // Phones and tablets ask sites for their desktop pages; a desktop already gets them.
        menu_item(move || {
            if browser.current().is_some_and(|t| t.desktop.get()) {
                res::str::request_mobile_site().format()
            } else {
                res::str::request_desktop_site().format()
            }
        })
        .id(day::id!(more_desktop_site))
        .enabled(move || has_page() && TOUCH)
        .action(move || toggle_desktop(browser)),
        sub_menu(res::str::blocking_this_site(), blocking_menu(browser)),
        menu_item(res::str::hide_toolbar())
            .id(day::id!(more_hide_toolbar))
            .enabled(move || has_page() && compact())
            .action(move || {
                with_animation(AnimSpec::ease_out(220), || browser.chrome_hidden.set(true))
            }),
        menu_separator(),
        menu_item(res::str::copy_link())
            .id(day::id!(more_copy_link))
            .enabled(has_page)
            .action(move || {
                if let Some(t) = browser.current_untracked() {
                    day_part_clipboard::set_text(&t.url_untracked());
                }
            }),
        menu_item(res::str::history())
            .id(day::id!(more_history))
            .action(move || browser.library.set(Some(Pane::History))),
        menu_separator(),
    ];
    entries.extend(page_actions::commands(browser));
    entries.push(menu_separator());
    entries.push(
        menu_item(res::str::settings())
            .id(day::id!(more_settings))
            .action(|| {
                day_piece_settings::open();
            }),
    );
    entries
}

/// Step the page zoom: `1` in, `-1` out, `0` back to the default.
pub fn zoom(browser: Browser, step: i32) {
    let Some(t) = browser.current_untracked() else {
        return;
    };
    let now = t.zoom.get_untracked();
    let steps = settings::ZOOM_STEPS;
    let next = match step {
        0 => settings::PAGE_ZOOM.get_untracked(),
        s if s > 0 => steps.iter().copied().find(|z| *z > now).unwrap_or(now),
        _ => steps
            .iter()
            .rev()
            .copied()
            .find(|z| *z < now)
            .unwrap_or(now),
    };
    t.set_zoom(next);
}

// ---------------------------------------------------------------------------------------------
// Suggestions
// ---------------------------------------------------------------------------------------------

/// The suggestion list under the address field: the whole page on a phone, a dropdown under
/// the field on a wider window.
fn suggestions(browser: Browser) -> impl Piece {
    switch(compact, move |phone| {
        if *phone {
            scroll(suggestion_rows(browser))
                .background(SystemColor::Background)
                .grow(Dimension::Both)
                .id(day::id!(suggestions))
                .any()
        } else {
            // Three buttons precede the address and six follow it. On small
            // tablets let long suggestion titles use the whole available width.
            let margins = move || {
                let pitch = TOOL_SIDE + TOOL_GAP;
                if day::size_class().is_some_and(|c| c.width == WidthClass::Medium) {
                    Insets::new(4.0, BAR_SIDE, 0.0, BAR_SIDE)
                } else {
                    Insets::new(4.0, BAR_SIDE + 3.0 * pitch, 0.0, BAR_SIDE + 6.0 * pitch)
                }
            };
            suggestion_rows(browser)
                .surface(
                    Surface::new()
                        .fill(SystemColor::ElevatedSurface)
                        .corner_radius(12.0)
                        .border(tone(0.12, 0.14), 1.0),
                )
                .grow(Dimension::Width)
                .max_width(ADDRESS_MAX)
                .padding(margins)
                .aligned(Alignment::Top)
                .grow(Dimension::Both)
                .id(day::id!(suggestions))
                .any()
        }
    })
}

fn suggestion_rows(browser: Browser) -> impl Piece {
    let omnibox = browser.omnibox;
    let rows = move || {
        omnibox
            .rows
            .get()
            .into_iter()
            .enumerate()
            .collect::<Vec<_>>()
    };
    column((each(
        items(rows, |(i, r): &(usize, Row)| (*i, row_text(r))),
        move |slot: ItemSlot<(usize, Row), (usize, String)>| {
            let index = slot.key().0;
            suggestion_row(browser, index, move || slot.field(|(_, r)| r.clone()))
        },
    ),))
    .spacing(0.0)
    .padding(Insets::new(4.0, 0.0, 4.0, 0.0))
}

fn suggestion_row(
    browser: Browser,
    index: usize,
    item: impl Fn() -> Row + Copy + 'static,
) -> impl Piece {
    let omnibox = browser.omnibox;
    let highlighted = move || omnibox.highlight.get() == Some(index);
    let engine_name = move || settings::engine_name(&settings::engine());
    let (title, subtitle) = (
        move || match item() {
            Row::Page { title, url, .. } => {
                if title.trim().is_empty() {
                    address::display(&url, true)
                } else {
                    title
                }
            }
            Row::Search { terms, .. } => terms,
            Row::Visit { url } => address::display(&url, true),
        },
        move || match item() {
            Row::Page {
                url,
                kind: RowKind::OpenTab,
                ..
            } => res::str::switch_to_tab(address::display(&url, false)).format(),
            Row::Page { url, .. } => address::display(&url, true),
            Row::Search {
                suggested: false, ..
            } => res::str::search_with(engine_name()).format(),
            Row::Search {
                suggested: true, ..
            } => String::new(),
            Row::Visit { .. } => res::str::go_to_site().format(),
        },
    );
    let glyph = move || match item() {
        Row::Page {
            kind: RowKind::TopHit,
            ..
        } => res::vectors::star_fill,
        Row::Page {
            kind: RowKind::Bookmark,
            ..
        } => res::vectors::star,
        Row::Page {
            kind: RowKind::OpenTab,
            ..
        } => res::vectors::tab_switch,
        Row::Page {
            kind: RowKind::History,
            ..
        } => res::vectors::history,
        Row::Search { .. } => res::vectors::search,
        Row::Visit { .. } => res::vectors::globe,
    };
    row((
        switch(glyph, |g| {
            vector(g.clone())
                .tint(SystemColor::SecondaryText)
                .a11y(|a| a.decorative())
                .frame(18.0, 18.0)
                .any()
        }),
        column((
            label(title).single_line(),
            when(
                move || !subtitle().is_empty(),
                move || {
                    label(subtitle)
                        .font(Font::Caption)
                        .secondary()
                        .single_line()
                },
            ),
        ))
        .align(HAlign::Leading)
        .spacing(1.0)
        .grow(Dimension::Width),
        when(
            move || {
                matches!(
                    item(),
                    Row::Search {
                        suggested: true,
                        ..
                    }
                )
            },
            move || {
                button(res::str::fill_in_search())
                    .image(res::vectors::insert_text)
                    .icon_only()
                    .plain()
                    .action(move || {
                        let text = row_text(&item());
                        omnibox.edited(browser, format!("{text} "));
                    })
            },
        ),
    ))
    .spacing(10.0)
    .align(VAlign::Center)
    .padding(Insets::new(8.0, 14.0, 8.0, 14.0))
    .background(move || {
        if highlighted() {
            SystemColor::Accent.with_alpha(0.22)
        } else {
            Ink::CLEAR
        }
    })
    .on_tap(move || omnibox.choose(browser, item(), crate::native::click_destination()))
    .a11y(move |a| {
        a.role(Role::Button)
            .label(title)
            .value(subtitle)
            .selected(highlighted)
    })
    .id(day::id!(suggestion, index))
}

// ---------------------------------------------------------------------------------------------
// Find in page
// ---------------------------------------------------------------------------------------------

/// The Find field, toolbar arrows and Edit menu all operate on the same page.
pub(crate) fn run_find(tab: Tab, script: String) {
    day::task(async move {
        if let Ok(reply) = tab.js.eval(script).await
            && tab.find.open.try_get() == Some(true)
        {
            tab.find.matches.set(scripts::parse_matches(&reply));
        }
    });
}

pub(crate) fn close_find(tab: Tab) {
    tab.find.open.set(false);
    tab.find.query.set(String::new());
    tab.find.matches.set((0, 0));
    day::task(async move {
        let _ = tab.js.eval(scripts::find_clear()).await;
    });
}

fn find_bar(browser: Browser) -> impl Piece {
    let Some(tab) = untrack(|| browser.current()) else {
        return spacer().height(0.0).any();
    };
    let find = tab.find;
    let run = move |script| run_find(tab, script);
    watch(move || find.query.get(), move |q, _| run(scripts::find(q)));
    let close = move || close_find(tab);
    row((
        text_field(find.query)
            .placeholder(res::str::find_placeholder())
            .submit_label(SubmitLabel::Search)
            .on_submit(move || run(scripts::find_next()))
            .on_key(move |key| match key.key {
                Key::ArrowDown => run(scripts::find_next()),
                Key::ArrowUp => run(scripts::find_previous()),
                Key::Escape => close(),
                _ => {}
            })
            .focused(Signal::new(true))
            .a11y(|a| a.label(res::str::find_placeholder()))
            .id(day::id!(find_field))
            .grow(Dimension::Width),
        label(move || {
            let (current, total) = find.matches.get();
            if find.query.with(|q| q.is_empty()) {
                String::new()
            } else if total == 0 {
                res::str::find_none().format()
            } else {
                res::str::find_count(res::str::FindCount {
                    current: i64::from(current),
                    total: i64::from(total),
                })
                .format()
            }
        })
        .font(Font::Caption)
        .secondary()
        .id(day::id!(find_count)),
        button(res::str::find_previous())
            .icon(crate::res::vectors::chevron_up.symbol())
            .icon_only()
            .plain()
            .enabled(move || find.matches.get().1 > 0)
            .action(move || run(scripts::find_previous()))
            .id(day::id!(find_previous))
            .accessory_slot(),
        button(res::str::find_next())
            .icon(crate::res::vectors::chevron_down.symbol())
            .icon_only()
            .plain()
            .enabled(move || find.matches.get().1 > 0)
            .action(move || run(scripts::find_next()))
            .id(day::id!(find_next))
            .accessory_slot(),
        button(res::str::done())
            .action(close)
            .id(day::id!(find_done)),
    ))
    .spacing(6.0)
    .align(VAlign::Center)
    .padding(Insets::new(6.0, 10.0, 6.0, 10.0))
    .background(SystemColor::Surface)
    .id(day::id!(find_bar))
    .any()
}

// ---------------------------------------------------------------------------------------------
// Phone
// ---------------------------------------------------------------------------------------------

// ---------------------------------------------------------------------------------------------
// Phones: Safari's bars on iOS, Chrome's on Android
// ---------------------------------------------------------------------------------------------

/// Chrome's layout on Android and HarmonyOS: the omnibox across the top with Home, the tab count
/// and the ⋮ menu, and no bottom toolbar (the system's Back takes the page back). Safari's
/// elsewhere: the address bar over five buttons at the bottom.
pub const CHROME_LAYOUT: bool = cfg!(any(target_os = "android", target_env = "ohos"));

/// The phone's address bar sits at the top of the window (Settings > Tabs). A tracked read.
pub fn address_on_top() -> bool {
    settings::ADDRESS_AT_TOP.get()
}

/// The bars above the page on a phone: Chrome's toolbar, or Safari's address bar when the user
/// moved it to the top. Gone while the bars are hidden.
fn phone_top(browser: Browser) -> impl Piece {
    let hidden = browser.chrome_hidden;
    switch(
        move || {
            (
                hidden.get() && !browser.omnibox.focused.get(),
                CHROME_LAYOUT,
            )
        },
        move |(hidden, chrome)| match (hidden, chrome) {
            (false, true) => chrome_bar(browser).any(),
            (true, true) => spacer().height(0.0).any(),
            (false, false) => safari_pill_bar(browser).any(),
            (true, false) => mini_bar(browser).any(),
        },
    )
    .id(day::id!(top_bar))
}

/// The bars under the page on a phone: Safari's address bar and toolbar (or only the toolbar
/// when the address bar is at the top), Chrome's toolbar when the user moved it down.
fn phone_bottom(browser: Browser) -> impl Piece {
    let hidden = browser.chrome_hidden;
    let omnibox = browser.omnibox;
    // Editing never rebuilds the bar: the field would lose its focus with it. The toolbar under
    // Safari's address bar follows editing on its own.
    switch(
        move || {
            (
                hidden.get() && !omnibox.focused.get(),
                CHROME_LAYOUT,
                address_on_top(),
            )
        },
        move |(hidden, chrome, top)| match (hidden, chrome, top) {
            (true, true, _) => spacer().height(0.0).any(),
            (false, true, _) => chrome_bar(browser).any(),
            // Safari tucks its bars into the page's site name at the bottom edge.
            (true, false, false) => mini_bar(browser).any(),
            (true, false, true) => spacer().height(0.0).any(),
            (false, false, true) => safari_toolbar(browser).any(),
            (false, false, false) => column((
                safari_pill_bar(browser),
                when(
                    move || !omnibox.focused.get(),
                    move || safari_toolbar(browser),
                ),
            ))
            .any(),
        },
    )
    .background(BAR)
    .id(day::id!(bottom_bar))
}

/// The bars' backdrop: the grouped background Safari's bars sit on.
const BAR: Ink = Ink::adaptive(Color::hex(0xf2f2f7), Color::hex(0x1c1c1e));

/// The address pill's own color: white over the light bar, a lifted gray over the dark one.
const PILL: Ink = Ink::adaptive(Color::hex(0xffffff), Color::hex(0x3a3a3c));

/// The site the page is on, as the bars show it at rest: `en.wikipedia.org`.
fn resting_site(browser: Browser) -> String {
    match browser.current() {
        Some(t) if t.has_page() => address::display(&t.url(), false),
        _ => String::new(),
    }
}

/// Safari's address bar: a floating pill holding the page menu, the site (or the field while
/// editing) and Reload, with Cancel beside it while editing.
fn safari_pill_bar(browser: Browser) -> impl Piece {
    let omnibox = browser.omnibox;
    let editing = move || omnibox.focused.get();
    let has_page = move || browser.current().is_some_and(|t| t.has_page());
    let secure = move || browser.current().is_some_and(|t| t.secure());
    // At rest the site name sits centered over the field, as Safari shows it; a tap starts
    // editing in the field underneath.
    let resting = move || {
        row((
            spacer(),
            when(secure, || {
                vector(res::vectors::lock)
                    .tint(SystemColor::SecondaryText)
                    .frame(14.0, 14.0)
                    .a11y(|a| a.label(res::str::secure_connection()))
            }),
            label(move || {
                let site = resting_site(browser);
                if site.is_empty() {
                    let engine = settings::engine();
                    res::str::address_placeholder(settings::engine_name(&engine)).format()
                } else {
                    site
                }
            })
            .single_line()
            .color(move || {
                if has_page() {
                    SystemColor::Text
                } else {
                    SystemColor::SecondaryText
                }
            }),
            spacer(),
        ))
        .spacing(4.0)
        .align(VAlign::Center)
        .background(PILL)
        .on_tap(move || omnibox.focused.set(true))
        .a11y(move |a| {
            a.role(Role::Button)
                .label(res::str::address_field())
                .value(move || resting_site(browser))
        })
        .id(day::id!(address_resting))
    };
    let pill = row((
        when(
            move || !editing(),
            move || {
                menu_button(res::str::page_menu(), move || page_menu(browser))
                    .icon(crate::res::vectors::ellipsis.symbol())
                    .icon_only()
                    .plain()
                    .enabled(has_page)
                    .id(day::id!(page_menu))
                    .apply_if(cfg!(feature = "appkit"), ToolbarLook::toolbar_slot)
            },
        ),
        zstack((address_input(browser), when(move || !editing(), resting))).grow(Dimension::Width),
        switch(
            move || {
                let text = !omnibox.text.with(String::is_empty);
                let loading = browser.current().is_some_and(|t| t.loading());
                (editing(), text, has_page(), loading)
            },
            move |(editing, text, page, loading)| {
                if *editing && *text {
                    button(res::str::clear_text())
                        .icon(crate::res::vectors::xmark.symbol())
                        .icon_only()
                        .plain()
                        .action(move || omnibox.edited(browser, String::new()))
                        .id(day::id!(address_clear))
                        .apply_if(cfg!(feature = "appkit"), ToolbarLook::toolbar_slot)
                        .any()
                } else if !*editing && *page {
                    button(if *loading {
                        res::str::stop_loading()
                    } else {
                        res::str::reload()
                    })
                    .icon(if *loading {
                        crate::res::vectors::xmark.symbol()
                    } else {
                        crate::res::vectors::arrow_clockwise.symbol()
                    })
                    .icon_only()
                    .plain()
                    .action(move || {
                        if let Some(t) = browser.current_untracked() {
                            t.reload_or_stop();
                        }
                    })
                    .id(day::id!(reload))
                    .apply_if(cfg!(feature = "appkit"), ToolbarLook::toolbar_slot)
                    .any()
                } else {
                    spacer().width(0.0).any()
                }
            },
        ),
    ))
    .spacing(4.0)
    .align(VAlign::Center)
    .height(44.0)
    .padding(Insets::new(0.0, 6.0, 0.0, 10.0))
    .surface(
        Surface::new()
            .fill(PILL)
            .corner_radius(12.0)
            .border(tone(0.08, 0.1), 0.5),
    )
    .overlay_aligned(
        Alignment::Bottom,
        progress_line(browser, 2.5).padding(Insets::new(0.0, 14.0, 0.0, 14.0)),
    )
    .grow(Dimension::Width)
    .id(day::id!(address_bar));
    row((
        pill,
        when(editing, move || {
            button(res::str::cancel())
                .plain()
                .action(move || omnibox.end_editing(browser))
                .id(day::id!(address_cancel))
        }),
    ))
    .spacing(10.0)
    .align(VAlign::Center)
    .padding(Insets::new(8.0, 20.0, 6.0, 20.0))
    .background(BAR)
}

/// One of the toolbar's five buttons: the same glyph size and the same share of the width each,
/// so they sit evenly as Safari's do.
fn bar_button(
    id: ElementId,
    text: LocalizedText,
    symbol: day::ImageName,
    enabled: impl Fn() -> bool + 'static,
    action: impl Fn() + 'static,
    menu: Option<Rc<dyn Fn() -> Vec<MenuEntry>>>,
) -> impl Piece {
    let b = button(text)
        .icon(symbol)
        .icon_only()
        .plain()
        .enabled(enabled)
        .action(action);
    // The id names the button itself, so it goes on before any modifier that wraps it.
    match menu {
        Some(menu) => b.context_menu(move || menu()).id(id),
        None => b.id(id),
    }
    .toolbar_glyph()
    .grow(Dimension::Width)
}

/// Safari's toolbar: Back, Forward, Share, Bookmarks and Tabs, spread evenly across the bar.
fn safari_toolbar(browser: Browser) -> impl Piece {
    let current = move || browser.current();
    row((
        bar_button(
            day::id!(back),
            res::str::back(),
            crate::res::vectors::chevron_backward.symbol(),
            move || current().is_some_and(|t| t.can_go_back()),
            move || {
                if let Some(t) = browser.current_untracked() {
                    t.go_back();
                }
            },
            None,
        ),
        bar_button(
            day::id!(forward),
            res::str::forward(),
            crate::res::vectors::chevron_forward.symbol(),
            move || current().is_some_and(|t| t.can_go_forward()),
            move || {
                if let Some(t) = browser.current_untracked() {
                    t.go_forward();
                }
            },
            None,
        ),
        bar_button(
            day::id!(share),
            res::str::share(),
            crate::res::vectors::square_and_arrow_up.symbol(),
            move || current().is_some_and(|t| t.has_page()),
            move || share_current(browser),
            Some(Rc::new(move || page_menu(browser))),
        ),
        bar_button(
            day::id!(library),
            res::str::show_library(),
            crate::res::vectors::book.symbol(),
            || true,
            move || browser.library.set(Some(Pane::Bookmarks)),
            Some(Rc::new(move || {
                vec![
                    menu_item(res::str::add_bookmark()).action(move || bookmark_current(browser)),
                    menu_item(res::str::history())
                        .action(move || browser.library.set(Some(Pane::History))),
                    menu_item(res::str::find_on_page()).action(move || open_find(browser)),
                    menu_item(res::str::settings()).action(|| {
                        day_piece_settings::open();
                    }),
                ]
            })),
        ),
        bar_button(
            day::id!(tabs_button),
            res::str::show_all_tabs(),
            crate::res::vectors::square_on_square.symbol(),
            || true,
            move || browser.show_overview(),
            Some(Rc::new(move || tabs_menu(browser))),
        ),
    ))
    .align(VAlign::Center)
    .height(44.0)
    .padding(Insets::new(0.0, 8.0, 2.0, 8.0))
    .background(BAR)
}

/// The tabs button's long-press menu: new tabs, and closing this one.
fn tabs_menu(browser: Browser) -> Vec<MenuEntry> {
    vec![
        menu_item(res::str::new_tab()).action(move || browser.new_tab(false)),
        menu_item(res::str::new_private_tab())
            .enabled(private_supported)
            .action(move || browser.new_tab(true)),
        menu_separator(),
        menu_item(res::str::close_tab()).action(move || browser.close_current()),
    ]
}

/// The bars tucked away while reading: only the site's name, small, at the window's edge. A tap
/// brings the bars back.
fn mini_bar(browser: Browser) -> impl Piece {
    label(move || resting_site(browser))
        .font(Font::Caption)
        .single_line()
        .align(TextAlign::Center)
        .grow(Dimension::Width)
        .padding(Insets::new(6.0, 16.0, 4.0, 16.0))
        .background(BAR)
        .on_tap(move || {
            with_animation(AnimSpec::ease_out(220), || browser.chrome_hidden.set(false))
        })
        .a11y(|a| a.role(Role::Button).label(res::str::show_toolbar()))
        .id(day::id!(mini_bar))
}

/// Chrome's toolbar: Home, the omnibox (the site, or the field while editing), the tab count
/// and the ⋮ menu. While editing, the omnibox takes the whole bar.
fn chrome_bar(browser: Browser) -> impl Piece {
    // ArkUI adds its own insets inside the rounded text input. Use a 40 vp
    // target there so a 360 vp phone can still show the start of the host.
    const BUTTON: f64 = if cfg!(feature = "arkui") { 40.0 } else { 44.0 };
    let omnibox = browser.omnibox;
    let editing = move || omnibox.focused.get();
    let count = move || browser.tabs.keys().len();
    let omnibox_pill = row((
        address_indicator(browser),
        address_input(browser),
        when(
            move || editing() && !omnibox.text.with(String::is_empty),
            move || {
                button(res::str::clear_text())
                    .icon(crate::res::vectors::xmark.symbol())
                    .icon_only()
                    .plain()
                    .action(move || omnibox.edited(browser, String::new()))
                    .id(day::id!(address_clear))
            },
        ),
    ))
    .spacing(if NATIVE_FRAME { 4.0 } else { 10.0 })
    .align(VAlign::Center)
    .height(40.0)
    .apply_if(!NATIVE_FRAME, |bar| {
        bar.padding(Insets::new(0.0, 14.0, 0.0, 10.0))
            .background(SystemColor::Surface)
            .corner_radius(20.0)
    })
    .overlay_aligned(
        Alignment::Bottom,
        progress_line(browser, 2.5).padding(Insets::new(0.0, 18.0, 0.0, 18.0)),
    )
    .grow(Dimension::Width)
    .id(day::id!(address_bar));
    row((
        when(
            move || !editing(),
            move || {
                button(res::str::home())
                    .icon(crate::res::vectors::house.symbol())
                    .icon_only()
                    .plain()
                    .action(move || browser.go_home())
                    .id(day::id!(home))
                    .apply_if(cfg!(feature = "arkui"), |b| b.width(BUTTON))
            },
        ),
        omnibox_pill,
        when(
            move || !editing(),
            move || {
                row((
                    button(res::str::new_tab())
                        .icon(crate::res::vectors::plus.symbol())
                        .icon_only()
                        .plain()
                        .action(move || browser.new_tab(false))
                        .id(day::id!(new_tab_button))
                        .width(BUTTON),
                    // Chrome's tab switcher: the count in a rounded square.
                    label(move || {
                        let n = count();
                        if n > 99 {
                            ":D".to_string()
                        } else {
                            n.to_string()
                        }
                    })
                    .font(Font::Footnote)
                    .bold()
                    .color(SystemColor::SecondaryText)
                    .align(TextAlign::Center)
                    .frame(22.0, 22.0)
                    // In the bar's icon color, beside the home, new-tab and menu glyphs.
                    .surface(
                        Surface::new()
                            .corner_radius(5.0)
                            .border(SystemColor::SecondaryText, 2.0),
                    )
                    .padding(Insets::new(11.0, 13.0, 11.0, 13.0))
                    .on_tap(move || browser.show_overview())
                    .context_menu(move || tabs_menu(browser))
                    .a11y(move |a| {
                        a.role(Role::Button)
                            .label(res::str::tab_count(count() as i64))
                    })
                    .id(day::id!(tabs_button)),
                    menu_button(res::str::more(), move || chrome_menu(browser))
                        .icon(crate::res::vectors::ellipsis.symbol())
                        .icon_only()
                        .plain()
                        .id(day::id!(more))
                        .width(BUTTON),
                ))
                .align(VAlign::Center)
                // The omnibox gives way to these, never the other way round.
                .min_width(2.0 * BUTTON + 48.0)
            },
        ),
        when(editing, move || {
            button(res::str::cancel())
                .plain()
                .action(move || omnibox.end_editing(browser))
                .id(day::id!(address_cancel))
        }),
    ))
    .spacing(4.0)
    .align(VAlign::Center)
    .height(56.0)
    .padding(Insets::new(0.0, 4.0, 0.0, 4.0))
    // The window's own surface, which the status bar above shows too, so the two read as one
    // bar, as in Chrome.
    .background(SystemColor::Background)
}

/// Chrome's ⋮ menu: the page's commands first, then the browser's.
fn chrome_menu(browser: Browser) -> Vec<MenuEntry> {
    let has_page = move || browser.current().is_some_and(|t| t.has_page());
    let marked = move || {
        browser
            .current()
            .is_some_and(|t| library::is_bookmarked(library::bookmarks(), &t.url()))
    };
    let mut entries = vec![
        menu_item(res::str::forward())
            .icon(crate::res::vectors::chevron_forward.symbol())
            .enabled(move || browser.current().is_some_and(|t| t.can_go_forward()))
            .id(day::id!(more_forward))
            .action(move || {
                if let Some(t) = browser.current_untracked() {
                    t.go_forward();
                }
            }),
        menu_item(move || {
            if marked() {
                res::str::remove_bookmark().format()
            } else {
                res::str::add_bookmark().format()
            }
        })
        .icon(crate::res::vectors::star.symbol())
        .enabled(has_page)
        .action(move || bookmark_current(browser)),
        menu_item(move || {
            if browser.current().is_some_and(|t| t.loading()) {
                res::str::stop_loading().format()
            } else {
                res::str::reload().format()
            }
        })
        .icon(crate::res::vectors::arrow_clockwise.symbol())
        .enabled(has_page)
        .action(move || {
            if let Some(t) = browser.current_untracked() {
                t.reload_or_stop();
            }
        }),
        menu_separator(),
        menu_item(res::str::new_tab())
            .icon(crate::res::vectors::plus.symbol())
            .action(move || browser.new_tab(false)),
        menu_item(res::str::new_private_tab())
            .enabled(private_supported)
            .action(move || browser.new_tab(true)),
        menu_separator(),
        menu_item(res::str::history())
            .icon(crate::res::vectors::clock_arrow_circlepath.symbol())
            .id(day::id!(more_history))
            .action(move || browser.library.set(Some(Pane::History))),
        menu_item(res::str::bookmarks())
            .icon(crate::res::vectors::book.symbol())
            .action(move || browser.library.set(Some(Pane::Bookmarks))),
        menu_separator(),
        menu_item(res::str::share())
            .icon(crate::res::vectors::square_and_arrow_up.symbol())
            .enabled(has_page)
            .action(move || share_current(browser)),
        menu_item(res::str::find_on_page())
            .icon(crate::res::vectors::magnifyingglass.symbol())
            .enabled(has_page)
            .action(move || open_find(browser)),
        sub_menu(res::str::text_size(), text_size_menu(browser)),
        sub_menu(res::str::blocking_this_site(), blocking_menu(browser)),
        menu_item(res::str::desktop_site())
            .checked(move || browser.current().is_some_and(|t| t.desktop.get()))
            .enabled(has_page)
            .action(move || toggle_desktop(browser)),
        menu_separator(),
    ];
    entries.extend(page_actions::commands(browser));
    entries.push(menu_separator());
    entries.push(
        menu_item(res::str::settings())
            .id(day::id!(more_settings))
            .action(|| {
                day_piece_settings::open();
            }),
    );
    entries
}

/// Content blocking for the page's site, as Vivaldi's shield offers it: the default level or one
/// of its own, with what the page had blocked where the engine reports it.
fn blocking_menu(browser: Browser) -> Vec<MenuEntry> {
    let url = move || browser.current().map(|t| t.url()).unwrap_or_default();
    let label = crate::adblock::level_label;
    let own = move || {
        let site = address::site(&url())?;
        let sites: netskip_adblock::SiteLevels =
            serde_json::from_str(&crate::adblock::SITE_LEVELS.get()).ok()?;
        sites.get(&site).map(|l| l.id())
    };
    let mut entries = Vec::new();
    if day_piece_webview::blocked_report_support() != Support::Unsupported {
        entries.push(
            menu_item(move || {
                let n = browser.current().map(|t| t.blocked.get()).unwrap_or(0);
                res::str::blocked_count(n as i64).format()
            })
            .enabled(|| false),
        );
        entries.push(menu_separator());
    }
    entries.push(
        menu_item(move || {
            res::str::blocking_site_default(label(&crate::adblock::LEVEL.get())).format()
        })
        .checked(move || own().is_none())
        .action(move || crate::adblock::set_site_level(&url(), None)),
    );
    for id in crate::adblock::LEVELS {
        entries.push(
            menu_item(label(id))
                .checked(move || own() == Some(id))
                .action(move || {
                    crate::adblock::set_site_level(&url(), Some(crate::adblock::level_from_id(id)))
                }),
        );
    }
    entries
}

/// Ask the current tab's site for its desktop page, or its mobile page again.
pub fn toggle_desktop(browser: Browser) {
    if let Some(t) = browser.current_untracked() {
        t.desktop.update(|d| *d = !*d);
    }
}

/// Text size: larger, smaller, and back to the default, with the current size as the title.
fn text_size_menu(browser: Browser) -> Vec<MenuEntry> {
    vec![
        menu_item(res::str::zoom_in())
            .icon(crate::res::vectors::plus_magnifyingglass.symbol())
            .action(move || zoom(browser, 1)),
        menu_item(res::str::zoom_out())
            .icon(crate::res::vectors::minus_magnifyingglass.symbol())
            .action(move || zoom(browser, -1)),
        menu_item(move || {
            let z = browser.current().map(|t| t.zoom.get()).unwrap_or(100);
            res::str::actual_size_percent(z).format()
        })
        .icon(crate::res::vectors::zoom__1_magnifyingglass.symbol())
        .action(move || zoom(browser, 0)),
    ]
}

// ---------------------------------------------------------------------------------------------
// The tab grid
// ---------------------------------------------------------------------------------------------

/// Every tab as a card, two across on a phone and more on a wider screen, with New Tab and Done
/// along the bottom, like Safari's tab overview.
fn overview_page(browser: Browser) -> impl Piece {
    let query = Signal::new(String::new());
    let matching = move || {
        let text = query.get();
        browser
            .tabs
            .keys()
            .into_iter()
            .filter(|key| {
                text.trim().is_empty()
                    || browser.tab(key).is_some_and(|tab| {
                        let url = if tab.has_page() {
                            tab.url()
                        } else {
                            String::new()
                        };
                        netskip_model::complete::tab_matches(&text, &tab.label(), &url)
                    })
            })
            .collect::<Vec<_>>()
    };
    let count = move || matching().len();
    column((
        text_field(query)
            .placeholder(res::str::search_tabs())
            .on_key(move |key| {
                if key.key == Key::Escape {
                    browser.overview.set(false);
                }
            })
            .a11y(|a| a.label(res::str::search_tabs()))
            .id(day::id!(tab_search))
            .padding(Space::M),
        when(
            move || count() == 0 && !query.get().trim().is_empty(),
            || {
                label(res::str::no_matches())
                    .secondary()
                    .id(day::id!(tabs_empty))
            },
        ),
        scroll(
            // Two cards across on a phone, more on a wider screen, as Safari lays them out.
            switch(
                move || {
                    // A cover may not carry the window's size class: a touch screen without one
                    // is taken for a phone.
                    let phone = compact() || (TOUCH && day::size_class().is_none());
                    let across = if phone { 2 } else { 4 };
                    (matching(), across)
                },
                move |(keys, across)| {
                    let rows: Vec<Vec<String>> = keys.chunks(*across).map(|c| c.to_vec()).collect();
                    let across = *across;
                    column((each(
                        items(move || rows.clone(), |r: &Vec<String>| r.join(",")),
                        move |slot: ItemSlot<Vec<String>, String>| {
                            let keys = slot.get();
                            let mut cards: Vec<AnyPiece> = keys
                                .into_iter()
                                .map(|key| {
                                    keyed(
                                        move || browser.tab(&key).map(|t| t.id),
                                        move |id: &u64| tab_card(browser, id.to_string()),
                                    )
                                    .grow(Dimension::Width)
                                    .any()
                                })
                                .collect();
                            while cards.len() < across {
                                cards.push(spacer().grow(Dimension::Width).any());
                            }
                            row(cards).spacing(16.0).align(VAlign::Top)
                        },
                    ),))
                    .spacing(16.0)
                    .padding(Space::L)
                    .any()
                },
            ),
        )
        .grow(Dimension::Both)
        .id(day::id!(tab_grid)),
        row((
            button(res::str::new_tab())
                .icon(crate::res::vectors::plus.symbol())
                .icon_only()
                .plain()
                .action(move || browser.new_tab(false))
                .context_menu(move || {
                    vec![
                        menu_item(res::str::new_private_tab())
                            .enabled(private_supported)
                            .action(move || browser.new_tab(true)),
                        menu_item(res::str::reopen_closed_tab())
                            .enabled(move || browser.has_closed())
                            .action(move || browser.reopen_closed()),
                    ]
                })
                .id(day::id!(overview_new))
                .toolbar_glyph(),
            label(move || res::str::tab_count(count() as i64).format())
                .font(Font::Headline)
                .align(TextAlign::Center)
                .grow(Dimension::Width)
                .id(day::id!(tab_count)),
            button(res::str::done())
                .plain()
                .action(move || browser.overview.set(false))
                .id(day::id!(overview_done)),
        ))
        .align(VAlign::Center)
        .padding(Insets::new(8.0, 16.0, 8.0, 16.0))
        .background(SystemColor::Surface),
    ))
    .grow(Dimension::Both)
    .id(day::id!(overview))
}

fn tab_card(browser: Browser, key: String) -> impl Piece {
    let Some(tab) = untrack(|| browser.tab(&key)) else {
        return spacer().width(0.0).any();
    };
    // By the tab's id, so the predicate is `Copy` and every part of the card can read it.
    let id = tab.id;
    let selected = move || browser.tabs.selected().and_then(|k| k.parse::<u64>().ok()) == Some(id);
    let (k1, k2) = (key.clone(), key.clone());
    let close = button(res::str::close_tab())
        .icon(crate::res::vectors::xmark.symbol())
        .icon_only()
        .plain()
        .compact()
        .id(day::id!(card_close, k1.clone()))
        .action(move || close_clicked(browser, &k1));
    let preview = switch(
        move || (tab.snapshot.get(), tab.has_page()),
        move |(snapshot, page)| match (snapshot, page) {
            // The card's own label names the tab, and its icon beside the title marks a
            // private one, so the preview says nothing more.
            (_, _) if tab.private => vector(res::vectors::incognito)
                .tint(SystemColor::SecondaryText)
                .a11y(|a| a.decorative())
                .frame(44.0, 44.0)
                .aligned(Alignment::Center)
                .grow(Dimension::Both)
                .any(),
            (Some(shot), true) => image(shot.0.to_vec())
                .a11y(|a| a.decorative())
                .grow(Dimension::Both)
                .any(),
            (_, true) => site_icon(move || tab.url(), 56.0)
                .aligned(Alignment::Center)
                .grow(Dimension::Both)
                .any(),
            (_, false) => vector(res::vectors::globe)
                .tint(SystemColor::SecondaryText)
                .a11y(|a| a.decorative())
                .frame(40.0, 40.0)
                .aligned(Alignment::Center)
                .grow(Dimension::Both)
                .any(),
        },
    )
    .background(SystemColor::Background)
    .aspect_ratio(0.78)
    .grow(Dimension::Width);
    let title = move || {
        label(move || tab.label())
            .font(Font::Footnote)
            .single_line()
    };
    let card = if CHROME_LAYOUT {
        // Chrome's card: a header with the site's icon, title and close, over the page; the
        // selected tab's header takes a tint of the accent and its frame the accent itself. The
        // tint stays light so the title and the close glyph read on it in their usual colors.
        column((
            row((
                tab_icon(tab, 16.0),
                title().color(SystemColor::Text).grow(Dimension::Width),
                close,
            ))
            .spacing(6.0)
            .align(VAlign::Center)
            .padding(Insets::new(6.0, 10.0, 6.0, 10.0))
            .background(move || {
                if selected() {
                    SystemColor::Accent.with_alpha(0.22)
                } else {
                    SystemColor::Surface.into()
                }
            }),
            preview,
        ))
        .grow(Dimension::Width)
        .surface(move || {
            Surface::new()
                .corner_radius(16.0)
                .border(SystemColor::Accent, if selected() { 3.0 } else { 0.0 })
        })
        .any()
    } else {
        // Safari's card: the page itself, rounded, with a close button in its corner, and the
        // site's icon and title under it; the selected tab is ringed in the accent color.
        column((
            preview
                .surface(move || {
                    let (edge, width) = if selected() {
                        (SystemColor::Accent.into(), 3.0)
                    } else {
                        (tone(0.1, 0.15), 0.5)
                    };
                    Surface::new().corner_radius(12.0).border(edge, width)
                })
                .overlay_aligned(
                    Alignment::TopTrailing,
                    close
                        .frame(26.0, 26.0)
                        .background(move || Color::rgba(0.0, 0.0, 0.0, 0.45))
                        .corner_radius(13.0)
                        .padding(6.0),
                )
                .grow(Dimension::Width),
            row((spacer(), tab_icon(tab, 14.0), title(), spacer()))
                .spacing(5.0)
                .align(VAlign::Center),
        ))
        .spacing(6.0)
        .grow(Dimension::Width)
        .any()
    };
    card.on_tap(move || {
        browser.tabs.select(&k2);
        browser.overview.set(false);
    })
    .a11y(move |a| {
        a.role(Role::Button)
            .label(move || tab.label())
            .value(move || private_note(tab))
            .selected(selected)
    })
    .context_menu({
        let key = key.clone();
        move || tab_menu(browser, key.clone())
    })
    .id(day::id!(tab_card, key))
    .any()
}

/// Whether a tab shows its start page; used by the grid's empty cards.
pub fn is_start(tab: Tab) -> bool {
    tab.start.get() || is_blank(&tab.location.get())
}

/// What a screen reader adds after a tab's title: that it is private, which only its glyph
/// shows. A private start page's title already says so.
fn private_note(tab: Tab) -> String {
    if tab.private && !is_start(tab) {
        res::str::private_tab().format()
    } else {
        String::new()
    }
}
