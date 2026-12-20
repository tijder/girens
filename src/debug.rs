//! Development aids, only compiled into debug builds.

use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib};

/// With `GIRENS_DEBUG_TIMING=1`, prints how long after process start `what`
/// happened. Call [`mark_start`] first thing in `main`.
pub fn mark(what: &str) {
    if std::env::var_os("GIRENS_DEBUG_TIMING").is_some() {
        eprintln!("timing: {what} after {} ms", start().elapsed().as_millis());
    }
}

pub fn mark_start() {
    start();
}

fn start() -> &'static std::time::Instant {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now)
}

/// With `GIRENS_DEBUG_SCREENSHOT=<file.png>` the window is rendered to that
/// file after `GIRENS_DEBUG_SCREENSHOT_DELAY` seconds (default 5) and the
/// application quits. Used to check the UI from scripts.
pub fn schedule_screenshot(window: &gtk::Window) {
    let Ok(path) = std::env::var("GIRENS_DEBUG_SCREENSHOT") else {
        return;
    };
    let delay = std::env::var("GIRENS_DEBUG_SCREENSHOT_DELAY")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(5);
    let window = window.downgrade();
    glib::timeout_add_local_once(Duration::from_secs(delay), move || {
        let Some(window) = window.upgrade() else {
            return;
        };
        match render(&window) {
            Some(texture) => match texture.save_to_png(&path) {
                Ok(()) => eprintln!("Screenshot written to {path}"),
                Err(err) => eprintln!("Could not write {path}: {err}"),
            },
            None => eprintln!("Could not render the window"),
        }
        // An open dialog keeps the window from closing, so then the process
        // simply ends; otherwise closing exercises the normal shutdown.
        if std::env::var_os("GIRENS_DEBUG_OPEN").is_some() {
            std::process::exit(0);
        }
        window.close();
    });
}

fn render(window: &gtk::Window) -> Option<gdk::Texture> {
    let (width, height) = (window.width(), window.height());
    let snapshot = gtk::Snapshot::new();
    gtk::WidgetPaintable::new(Some(window)).snapshot(&snapshot, width.into(), height.into());
    let node = snapshot.to_node()?;
    Some(window.renderer()?.render_texture(&node, None))
}

/// Does what `GIRENS_DEBUG_ACCOUNT` asks, once: switching connects again,
/// which must not repeat the step. Also called when the sign-in page shows,
/// to sign in from there.
pub fn account_step(window: &crate::window::PlexWindow) {
    static ACCOUNT_STEP: std::sync::Once = std::sync::Once::new();
    if let Ok(step) = std::env::var("GIRENS_DEBUG_ACCOUNT") {
        ACCOUNT_STEP.call_once(|| window.debug_account(&step));
    }
    // `GIRENS_DEBUG_WAITING=cancel@8`: presses that button of the page that
    // waits for the browser (`cancel` or `copy`), after so many seconds.
    static WAITING_STEP: std::sync::Once = std::sync::Once::new();
    if let Ok(step) = std::env::var("GIRENS_DEBUG_WAITING") {
        WAITING_STEP.call_once(|| {
            let Some((button, at)) = step.rsplit_once('@') else {
                return;
            };
            let (button, at) = (button.to_owned(), at.parse().unwrap_or(0));
            let window = window.downgrade();
            glib::timeout_add_local_once(Duration::from_secs(at), move || {
                if let Some(window) = window.upgrade() {
                    window.debug_waiting(&button);
                }
            });
        });
    }
}

/// With `GIRENS_DEBUG_LOGIN_URL=<file>` the page to sign in at is written to
/// that file instead of opened in the browser, for a script to sign in.
pub fn take_login_url(url: &str) -> bool {
    let Ok(file) = std::env::var("GIRENS_DEBUG_LOGIN_URL") else {
        return false;
    };
    if let Err(err) = std::fs::write(&file, url) {
        eprintln!("Could not write {file}: {err}");
    }
    true
}

/// Seconds between the actions of `GIRENS_DEBUG_ACTIVATE`.
const ACTIVATE_INTERVAL: u64 = 3;

/// With `GIRENS_DEBUG_ACTIVATE="show-show-by-id 123"` that window action is
/// activated once the server is connected; several actions separated by `;`
/// follow each other, to visit one page after another. With `GIRENS_DEBUG_SIDEBAR_ROW=3`
/// that sidebar row is selected; with `GIRENS_DEBUG_SEARCH=text` that is
/// searched for; with `GIRENS_DEBUG_OPEN=preferences|shortcuts|about|sync|accounts|login|pin|wrong-pin` that
/// dialog is opened; with `GIRENS_DEBUG_ACCOUNT="switch 1"` (or `sign-out 1`,
/// `add-server <url> <token>`, `add-ister <address>`, `add-plex`) that is done with the accounts, once. Lets
/// scripts open a page for a screenshot.
pub fn after_connect(window: &crate::window::PlexWindow) {
    if let Ok(spec) = std::env::var("GIRENS_DEBUG_ACTIVATE") {
        for (index, step) in spec.split(';').enumerate() {
            let mut parts = step.split_whitespace();
            let (Some(action), Some(key)) = (
                parts.next().map(str::to_owned),
                parts.next().map(str::to_owned),
            ) else {
                continue;
            };
            let window = window.downgrade();
            let delay = Duration::from_secs(ACTIVATE_INTERVAL * index as u64);
            glib::timeout_add_local_once(delay, move || {
                if let Some(window) = window.upgrade() {
                    gtk::prelude::ActionGroupExt::activate_action(
                        &window,
                        &action,
                        Some(&key.to_variant()),
                    );
                }
            });
        }
    }
    // `GIRENS_DEBUG_PLAYER="skip@12;seek 170@20"`: what to tell the player,
    // and after how many seconds (`skip`, `next`, `pause`, `resume` to answer the question where to start, `queue` to print it, `seek <seconds>`,
    // `subtitle <n>` for the n-th subtitle stream, `version <n>` for the n-th file,
    // `position` to print it).
    if let Ok(spec) = std::env::var("GIRENS_DEBUG_PLAYER") {
        for step in spec.split(';') {
            let Some((command, at)) = step.rsplit_once('@') else {
                continue;
            };
            let (command, at) = (command.trim().to_owned(), at.trim().parse().unwrap_or(0));
            let window = window.downgrade();
            glib::timeout_add_local_once(Duration::from_secs(at), move || {
                if let Some(window) = window.upgrade() {
                    window.debug_player(&command);
                }
            });
        }
    }
    // `GIRENS_DEBUG_REMOTE="sessions@10;follow@12"`: what to do with the
    // other players of an Ister server, and after how many seconds; see
    // `Link::debug`.
    if let Ok(spec) = std::env::var("GIRENS_DEBUG_REMOTE") {
        for step in spec.split(';') {
            let Some((command, at)) = step.rsplit_once('@') else {
                continue;
            };
            let (command, at) = (command.trim().to_owned(), at.trim().parse().unwrap_or(0));
            glib::timeout_add_local_once(Duration::from_secs(at), move || {
                if let Some(link) = crate::remote::Link::current() {
                    link.debug(&command);
                }
                crate::views::remote::debug(&command);
            });
        }
    }
    // `GIRENS_DEBUG_PLEX="GET /clients@8;GET /player/timeline/poll?wait=0|x-plex-target-client-identifier=abc@9"`:
    // asks the Plex server in use and prints what it says, tokens left out.
    if let Ok(spec) = std::env::var("GIRENS_DEBUG_PLEX") {
        for step in spec.split(';') {
            let Some((request, at)) = step.rsplit_once('@') else {
                continue;
            };
            let (request, at) = (request.trim().to_owned(), at.trim().parse().unwrap_or(0));
            glib::timeout_add_local_once(Duration::from_secs(at), move || {
                let Some(server) = crate::session::Session::current()
                    .server()
                    .and_then(|server| server.as_plex().cloned())
                else {
                    eprintln!("plex: no Plex server in use");
                    return;
                };
                glib::spawn_future_local(async move {
                    let shown = request.clone();
                    let answer = crate::runtime::run(async move {
                        let mut parts = request.split('|');
                        let line = parts.next().unwrap_or_default();
                        let (method, target) = line.split_once(' ').unwrap_or(("GET", line));
                        let (path, query) = target.split_once('?').unwrap_or((target, ""));
                        // `%26` in a value stands for the `&` that would end it.
                        let params: Vec<(&str, String)> = query
                            .split('&')
                            .filter_map(|pair| pair.split_once('='))
                            .map(|(name, value)| (name, value.replace("%26", "&")))
                            .collect();
                        let params: Vec<(&str, &str)> = params
                            .iter()
                            .map(|(name, value)| (*name, value.as_str()))
                            .collect();
                        let headers: Vec<(&str, &str)> =
                            parts.filter_map(|pair| pair.split_once('=')).collect();
                        let method = method.parse().unwrap_or(reqwest::Method::GET);
                        server.raw(method, path, &params, &headers, None).await
                    })
                    .await;
                    match answer {
                        Ok((status, body)) => {
                            eprintln!("plex: {shown} -> {status}\n{}", hide_tokens(&body))
                        }
                        Err(err) => eprintln!("plex: {shown} -> {err}"),
                    }
                });
            });
        }
    }
    account_step(window);
    if let Ok(dialog) = std::env::var("GIRENS_DEBUG_OPEN") {
        window.debug_open(&dialog);
    }
    if let Ok(query) = std::env::var("GIRENS_DEBUG_SEARCH") {
        window.search(&query);
    }
    if let Some(row) = std::env::var("GIRENS_DEBUG_SIDEBAR_ROW")
        .ok()
        .and_then(|value| value.parse().ok())
    {
        window.debug_select_sidebar_row(row);
    }
}

/// `text` without what follows `token=` or `"…Token":` in it.
fn hide_tokens(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.to_ascii_lowercase().find("token") {
        let (before, after) = rest.split_at(at + 5);
        out.push_str(before);
        let skip = after
            .char_indices()
            .skip_while(|(_, c)| matches!(c, '"' | ':' | '=' | ' ' | '\\'))
            .find(|(_, c)| matches!(c, '"' | '&' | ' ' | ',' | '<' | '>'))
            .map_or(after.len(), |(index, _)| index);
        out.push_str("=<hidden>");
        rest = &after[skip..];
    }
    out.push_str(rest);
    out.chars().take(6000).collect()
}
