// Copyright © The Daybrite Project
// SPDX-License-Identifier: GPL-2.0-or-later
//! Page commands shared by the app menu, both phone layouts and the desktop toolbar.

use crate::browser::{Browser, Tab, private_supported};
use crate::{fixtures, res};
use day::prelude::*;
use day_piece_webview::{MediaRequest, WebMenuAction, WebMenuItem, WebMenuTarget};
use netskip_model::address;

pub fn context_items() -> Vec<WebMenuItem> {
    use WebMenuTarget::{DownloadImage, Image, Link};
    let mut items = vec![
        WebMenuItem::new("copy", res::str::copy_link().format(), Link),
        WebMenuItem::new("share", res::str::share().format(), Link),
        WebMenuItem::new("image", res::str::open_image().format(), Image),
        WebMenuItem::new("save", res::str::save_image().format(), DownloadImage),
    ];
    if private_supported() {
        items.push(WebMenuItem::new(
            "private",
            res::str::open_private().format(),
            Link,
        ));
    }
    items.retain(|item| item.id != "share" || day::share_support() != Support::Unsupported);
    items
}

pub fn context_action(browser: Browser, tab: Tab, action: &WebMenuAction) {
    let url = fixtures::to_logical(&action.url);
    match action.id.as_str() {
        "copy" => {
            day_part_clipboard::set_text(&url);
        }
        "share" => {
            let _ = day::Share::url(url).present();
        }
        "image" => {
            browser.open(&url, true, tab.private, Some(tab.id));
        }
        "private" if private_supported() => {
            browser.open(&url, true, true, Some(tab.id));
        }
        // Image saves belong to the originating engine, including its cookies.
        _ => {}
    }
}

fn ready(browser: Browser) -> bool {
    browser
        .current()
        .is_some_and(|t| t.has_page() && !t.loading() && t.error.with(Option::is_none))
}

pub fn force_reload(browser: Browser) -> MenuEntry {
    menu_item(res::str::force_reload())
        .enabled(move || {
            ready(browser) && day_piece_webview::force_reload_support() != Support::Unsupported
        })
        .action(move || {
            if let Some(t) = browser.current_untracked() {
                t.force_reload();
            }
        })
}

pub fn print(browser: Browser) -> MenuEntry {
    menu_item(res::str::print_page())
        .enabled(move || {
            ready(browser) && day_piece_webview::print_support() != Support::Unsupported
        })
        .action(move || {
            if let Some(t) = browser.current_untracked() {
                day::task(async move {
                    if t.js.print().await.is_err() {
                        alert(res::str::print_failed())
                            .button(res::str::done(), ())
                            .await;
                    }
                });
            }
        })
}

pub fn save_pdf(browser: Browser) -> MenuEntry {
    menu_item(res::str::save_pdf())
        .enabled(move || ready(browser) && day_piece_webview::pdf_support() != Support::Unsupported)
        .action(move || {
            if let Some(t) = browser.current_untracked() {
                let site = address::site(&t.url_untracked()).unwrap_or_default();
                let name = day_piece_webview::sanitize_file_name(&site, "Net-Skip");
                day::task(async move {
                    match t.js.pdf().await {
                        Ok(data) if data.starts_with(b"%PDF-") => {
                            save_file(data)
                                .title(res::str::save_pdf())
                                .suggested_name(format!("{name}.pdf"))
                                .filter(res::str::save_pdf().format(), &["pdf"])
                                .await;
                        }
                        _ => {
                            alert(res::str::print_failed())
                                .button(res::str::done(), ())
                                .await;
                        }
                    }
                });
            }
        })
}

pub fn commands(browser: Browser) -> Vec<MenuEntry> {
    let mut commands = vec![
        force_reload(browser).id(day::id!(more_force_reload)),
        print(browser).id(day::id!(more_print)),
    ];
    if day_piece_webview::pdf_support() != Support::Unsupported {
        commands.push(save_pdf(browser).id(day::id!(more_save_pdf)));
    }
    commands
}

/// Android's synchronous callback needs an immediate decision. Ask on the first
/// attempt and allow a retry only in the same foreground tab and HTTPS origin.
pub fn media_policy(browser: Browser, tab: Tab) -> impl Fn(&MediaRequest) -> bool {
    let grant = Signal::new(None::<MediaRequest>);
    let asking = Signal::new(false);
    watch(
        move || (tab.location.get(), tab.page.get().loading),
        move |_, _| grant.set(None),
    );
    move |request| {
        let current = move || {
            browser
                .current_untracked()
                .is_some_and(|t| t.id == tab.id && t.has_page() && t.secure())
        };
        if !current() || !same_origin(&tab.url_untracked(), &request.origin) {
            return false;
        }
        if grant.get_untracked().as_ref() == Some(request) {
            return true;
        }
        if !asking.get_untracked() {
            asking.set(true);
            let request = request.clone();
            let page = tab.url_untracked();
            let generation = tab.loads.get_untracked();
            day::task(async move {
                let title = match (request.camera, request.microphone) {
                    (true, true) => res::str::allow_media(request.origin.clone()),
                    (true, false) => res::str::allow_camera(request.origin.clone()),
                    _ => res::str::allow_microphone(request.origin.clone()),
                };
                let allow = confirm(title)
                    .message(res::str::media_retry())
                    .confirm_label(res::str::allow())
                    .await;
                if asking.try_get().is_none() {
                    return;
                }
                asking.set(false);
                if allow
                    && current()
                    && page == tab.url_untracked()
                    && generation == tab.loads.get_untracked()
                {
                    grant.set(Some(request));
                }
            });
        }
        false
    }
}

fn same_origin(page: &str, origin: &str) -> bool {
    match (url::Url::parse(page), url::Url::parse(origin)) {
        (Ok(page), Ok(origin)) => page.scheme() == "https" && page.origin() == origin.origin(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_requires_the_exact_https_origin() {
        let page = "https://call.example/room";
        assert!(same_origin(page, "https://call.example:443"));
        assert!(!same_origin(page, "https://call.example:9443"));
        assert!(!same_origin(page, "https://other.example"));
        assert!(!same_origin("http://call.example", "http://call.example"));
        assert!(!same_origin(page, "null"));
    }
}
