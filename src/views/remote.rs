//! What plays on the other players of an Ister server, and what can be
//! done with it: the button that lists it, the remote control, the choice
//! of a device to play something on, and who plays along with what plays
//! here.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use girens_ister::remote::{Activity, Control, Device, PlayState, Repeat, Session};
use girens_model::model::Item;
use girens_model::ItemId;
use gtk::glib;

use crate::i18n::{gettext, gettext_f};
use crate::remote::Link;
use crate::{images, runtime, util};

/// The size of a cover in a list.
const COVER_SIZE: i32 = 40;
/// Pause in dragging a slider after which the other player is told.
const SLIDER_DELAY: Duration = Duration::from_millis(300);

fn clear(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

fn clear_list(list: &gtk::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

fn heading(text: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .margin_top(6)
        .build();
    label.add_css_class("heading");
    label
}

fn boxed_list() -> gtk::ListBox {
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .build();
    list.add_css_class("boxed-list");
    list
}

/// What is told of a session below its title: who plays it, where, and
/// whether it plays.
fn describe(link: &Link, session: &Session) -> String {
    let own_user = link.is_own_user(session);
    let device = if link.is_own(session) {
        Some(gettext("This device"))
    } else {
        session.device_name.clone()
    };
    let state = match (session.activity, session.play_state) {
        (Activity::Reading, _) => gettext("Reading"),
        (Activity::Game, _) => gettext("Playing a game"),
        (_, PlayState::Playing) => gettext("Playing"),
        (_, PlayState::Paused) => gettext("Paused"),
    };
    util::detail_line([
        session.user_name.clone().filter(|_| !own_user),
        device,
        Some(state),
    ])
}

fn title(session: &Session) -> String {
    session
        .title
        .clone()
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| gettext("Unknown"))
}

/// Shows the picture of a session in `image`, once it is fetched.
fn load_artwork(link: &Link, session: &Session, show: impl Fn(&gtk::gdk::Texture) + 'static) {
    let (Some(server), Some(id)) = (link.backend(), session.artwork.clone()) else {
        return;
    };
    // An Ister session names a picture; a Plex one has the path of it.
    let url = match &server {
        crate::backend::Server::Ister(server) => server.session_artwork(session),
        crate::backend::Server::Plex(server) => Some(server.image_url(&id, 600, 600).to_string()),
    };
    let Some(url) = url else {
        return;
    };
    glib::spawn_future_local(async move {
        let key = ItemId::new(&format!("session-{id}"));
        if let Some(texture) = images::cover(&server, key, &url).await {
            show(&texture);
        }
    });
}

// The button

/// Makes `button` the one that shows what plays elsewhere. It is only
/// there while something plays or another player of the user is on.
pub fn setup_button(button: &gtk::MenuButton) {
    button.set_visible(false);
    let Some(link) = Link::current() else {
        return;
    };
    button.set_icon_name("tv-symbolic");
    button.set_tooltip_text(Some(&gettext("Other devices")));
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(6)
        .margin_end(6)
        .width_request(340)
        .build();
    let popover = gtk::Popover::builder().child(&content).build();
    button.set_popover(Some(&popover));
    #[cfg(debug_assertions)]
    BUTTON.with(|known| {
        if known.borrow().upgrade().is_none() {
            known.replace(button.downgrade());
        }
    });

    let update = {
        let (button, content, popover, link) = (
            button.downgrade(),
            content.downgrade(),
            popover.downgrade(),
            link.clone(),
        );
        move || {
            let (Some(button), Some(content), Some(popover)) =
                (button.upgrade(), content.upgrade(), popover.upgrade())
            else {
                return;
            };
            button.set_visible(link.has_company());
            // Marked while this player plays along with another.
            if link.following().is_some() {
                button.add_css_class("accent");
            } else {
                button.remove_css_class("accent");
            }
            if popover.is_visible() {
                fill(&content, &popover, &link);
            }
        }
    };
    popover.connect_show({
        let (content, link) = (content.downgrade(), link.clone());
        move |popover| {
            if let Some(content) = content.upgrade() {
                fill(&content, popover, &link);
            }
        }
    });
    update();
    // The button stays for as long as the window does.
    link.connect_changed(update);
}

fn fill(content: &gtk::Box, popover: &gtk::Popover, link: &Link) {
    clear(content);
    let own_device = link.own_device();
    let sessions = link.sessions();

    if let Some(leader) = link.leader() {
        let row = adw::ActionRow::builder()
            .title(gettext("Playing along"))
            .subtitle(describe(link, &leader))
            .build();
        let stop = gtk::Button::builder()
            .label(gettext("Stop"))
            .valign(gtk::Align::Center)
            .build();
        stop.connect_clicked({
            let link = link.clone();
            move |_| link.stop_following()
        });
        row.add_suffix(&stop);
        let list = boxed_list();
        list.append(&row);
        content.append(&list);
    }

    if !sessions.is_empty() {
        content.append(&heading(&gettext("Playing now")));
        let list = boxed_list();
        for session in &sessions {
            list.append(&session_row(link, session, popover));
        }
        content.append(&list);
    }

    let others: Vec<Device> = link
        .devices()
        .into_iter()
        .filter(|device| device.online && Some(&device.id) != own_device.as_ref())
        .collect();
    if !others.is_empty() {
        content.append(&heading(&gettext("Other devices")));
        let list = boxed_list();
        for device in &others {
            let row = adw::ActionRow::builder().title(&device.name).build();
            // What plays here can go on there.
            if link.leads() {
                let go = gtk::Button::builder()
                    .label(gettext("Continue there"))
                    .valign(gtk::Align::Center)
                    .build();
                go.connect_clicked({
                    let (link, device, popover) =
                        (link.clone(), device.id.clone(), popover.downgrade());
                    move |_| {
                        link.move_to(&device);
                        if let Some(popover) = popover.upgrade() {
                            popover.popdown();
                        }
                    }
                });
                row.add_suffix(&go);
            }
            list.append(&row);
        }
        content.append(&list);
    }

    if sessions.is_empty() && others.is_empty() {
        let label = gtk::Label::builder()
            .label(gettext("Nothing plays, and no other device is on"))
            .margin_top(12)
            .margin_bottom(12)
            .build();
        label.add_css_class("dim-label");
        content.append(&label);
    }
}

fn session_row(link: &Link, session: &Session, popover: &gtk::Popover) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(glib::markup_escape_text(&title(session)))
        .subtitle(glib::markup_escape_text(&describe(link, session)))
        .title_lines(1)
        .subtitle_lines(1)
        .build();
    let cover = gtk::Image::builder()
        .pixel_size(COVER_SIZE)
        .icon_name("applications-multimedia-symbolic")
        .build();
    row.add_prefix(&cover);
    load_artwork(link, session, {
        let cover = cover.downgrade();
        move |texture| {
            if let Some(cover) = cover.upgrade() {
                cover.set_paintable(Some(texture));
            }
        }
    });

    let open = |present: fn(&gtk::Widget, &Link, &Session)| {
        let (link, session, popover) = (link.clone(), session.clone(), popover.downgrade());
        move || {
            let Some(popover) = popover.upgrade() else {
                return;
            };
            popover.popdown();
            if let Some(window) = popover.root() {
                present(window.upcast_ref(), &link, &session);
            }
        }
    };
    if session.activity != Activity::Playback {
        return row;
    }
    if link.is_own(session) {
        if !link.shares() {
            return row;
        }
        // Who plays along with what plays here, and who may control it.
        let people = gtk::Button::builder()
            .icon_name("system-users-symbolic")
            .tooltip_text(gettext("Who plays along and who may control"))
            .valign(gtk::Align::Center)
            .build();
        people.add_css_class("flat");
        if session.follower_count > 0 {
            people.set_label(&session.follower_count.to_string());
        }
        let open = open(present_own_session);
        people.connect_clicked(move |_| open());
        row.add_suffix(&people);
    } else if session.controllable {
        row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        row.set_activatable(true);
        let open = open(present_control);
        row.connect_activated(move |_| open());
    }
    row
}

// The remote control

struct Panel {
    link: Link,
    queue: ItemId,
    dialog: adw::Dialog,
    cover: gtk::Picture,
    title: gtk::Label,
    subtitle: gtk::Label,
    position: gtk::Scale,
    elapsed: gtk::Label,
    remaining: gtk::Label,
    play: gtk::Button,
    volume: gtk::Scale,
    volume_box: gtk::Box,
    repeat: gtk::Button,
    along: gtk::Button,
    fetch: gtk::Button,
    entries: gtk::ListBox,
    queue_heading: gtk::Label,
    /// The session as last told, and when.
    shown: RefCell<Option<(Session, Instant)>>,
    /// The picture and the entry of the queue that are on show.
    artwork: RefCell<Option<String>>,
    entry: RefCell<Option<String>>,
    /// A slider that was moved and waits to be told to the player.
    pending: RefCell<Option<glib::SourceId>>,
    /// Set while a slider is moved by the program rather than the user.
    setting: Cell<bool>,
    /// Until when what the user set on a slider is left as it is: what
    /// the player tells arrives later than what was asked of it.
    held: Cell<Option<Instant>>,
    closed: Cell<bool>,
}

fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .build();
    button.add_css_class("circular");
    button
}

/// Shows the remote control of a session that plays elsewhere.
pub fn present_control(parent: &gtk::Widget, link: &Link, session: &Session) {
    let cover = gtk::Picture::builder()
        .height_request(200)
        .can_shrink(true)
        .content_fit(gtk::ContentFit::Contain)
        .build();
    let title_label = gtk::Label::builder()
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    title_label.add_css_class("title-2");
    let subtitle = gtk::Label::builder()
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    subtitle.add_css_class("dim-label");

    let position = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 1000.0);
    position.set_hexpand(true);
    let elapsed = gtk::Label::new(None);
    let remaining = gtk::Label::new(None);
    for label in [&elapsed, &remaining] {
        label.add_css_class("numeric");
        label.add_css_class("caption");
    }
    let times = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    times.append(&elapsed);
    times.append(&position);
    times.append(&remaining);

    let previous = icon_button("media-skip-backward-symbolic", &gettext("Previous"));
    let play = icon_button("media-playback-start-symbolic", &gettext("Play"));
    play.add_css_class("suggested-action");
    play.set_width_request(48);
    play.set_height_request(48);
    let next = icon_button("media-skip-forward-symbolic", &gettext("Next"));
    let stop = icon_button("media-playback-stop-symbolic", &gettext("Stop"));
    let repeat = icon_button("media-playlist-repeat-symbolic", &gettext("Repeat"));
    let buttons = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .halign(gtk::Align::Center)
        .build();
    for button in [&repeat, &previous, &play, &next, &stop] {
        buttons.append(button);
    }

    let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 100.0, 5.0);
    volume.set_hexpand(true);
    let volume_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    volume_box.append(&gtk::Image::from_icon_name("audio-volume-medium-symbolic"));
    volume_box.append(&volume);

    let along = gtk::Button::with_label(&gettext("Play along"));
    let fetch = gtk::Button::with_label(&gettext("Continue here"));
    let actions = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .halign(gtk::Align::Center)
        .homogeneous(true)
        .build();
    actions.append(&along);
    actions.append(&fetch);

    let entries = boxed_list();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build();
    content.append(&cover);
    content.append(&title_label);
    content.append(&subtitle);
    content.append(&times);
    content.append(&buttons);
    content.append(&volume_box);
    content.append(&actions);
    let queue_heading = heading(&gettext("Play queue"));
    content.append(&queue_heading);
    content.append(&entries);

    let scrolled = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .child(&adw::Clamp::builder().maximum_size(480).child(&content).build())
        .build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&scrolled));
    let dialog = adw::Dialog::builder()
        .title(gettext("Remote control"))
        .content_width(460)
        .content_height(680)
        .child(&view)
        .build();

    let control = Rc::new(Panel {
        link: link.clone(),
        queue: session.queue_id(),
        dialog: dialog.clone(),
        cover,
        title: title_label,
        subtitle,
        position,
        elapsed,
        remaining,
        play,
        volume,
        volume_box,
        repeat,
        along,
        fetch,
        entries,
        queue_heading,
        shown: RefCell::default(),
        artwork: RefCell::default(),
        entry: RefCell::default(),
        pending: RefCell::default(),
        setting: Cell::new(false),
        held: Cell::new(None),
        closed: Cell::new(false),
    });

    let send = |control: &Rc<Panel>, what: fn(&Session) -> Control| {
        let control = Rc::downgrade(control);
        move |_: &gtk::Button| {
            let Some(control) = control.upgrade() else {
                return;
            };
            let shown = control.shown.borrow().clone();
            if let Some((session, _)) = shown {
                control.link.control(&session, what(&session));
            }
        }
    };
    previous.connect_clicked(send(&control, |_| Control::Previous));
    next.connect_clicked(send(&control, |_| Control::Next));
    stop.connect_clicked(send(&control, |_| Control::Stop));
    control.play.connect_clicked(send(&control, |session| {
        match session.play_state {
            PlayState::Playing => Control::Pause,
            PlayState::Paused => Control::Play,
        }
    }));
    control.repeat.connect_clicked(send(&control, |session| {
        Control::Repeat(match session.repeat_mode.unwrap_or_default() {
            Repeat::None => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::None,
        })
    }));
    control.along.connect_clicked({
        let control = Rc::downgrade(&control);
        move |_| {
            if let Some(control) = control.upgrade() {
                control.link.follow(control.queue);
                control.dialog.close();
            }
        }
    });
    control.fetch.connect_clicked({
        let control = Rc::downgrade(&control);
        move |_| {
            let Some(control) = control.upgrade() else {
                return;
            };
            let shown = control.shown.borrow().clone();
            if let Some((session, _)) = shown {
                control.link.fetch(&session);
                control.dialog.close();
            }
        }
    });

    // A slider tells the player once it rests, not at every step.
    let slide = |control: &Rc<Panel>, what: fn(f64) -> Control| {
        let control = Rc::downgrade(control);
        move |_: &gtk::Scale, _: gtk::ScrollType, value: f64| {
            let Some(control) = control.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if let Some(pending) = control.pending.take() {
                pending.remove();
            }
            control.held.set(Some(Instant::now() + Duration::from_secs(3)));
            let weak = Rc::downgrade(&control);
            let pending = glib::timeout_add_local_once(SLIDER_DELAY, move || {
                let Some(control) = weak.upgrade() else {
                    return;
                };
                control.pending.take();
                let shown = control.shown.borrow().clone();
                if let Some((session, _)) = shown {
                    control.link.control(&session, what(value));
                }
            });
            control.pending.replace(Some(pending));
            glib::Propagation::Proceed
        }
    };
    control
        .position
        .connect_change_value(slide(&control, |value| Control::Seek(value.max(0.0) as u64)));
    control
        .volume
        .connect_change_value(slide(&control, |value| Control::Volume(value.round() as i32)));

    dialog.connect_closed({
        let control = Rc::downgrade(&control);
        move |_| {
            if let Some(control) = control.upgrade() {
                control.closed.set(true);
            }
        }
    });
    let listener = link.connect_changed({
        let control = Rc::downgrade(&control);
        move || {
            if let Some(control) = control.upgrade() {
                control.update();
            }
        }
    });
    dialog.connect_closed({
        let link = link.clone();
        move |_| link.disconnect(listener)
    });
    // Between what the player tells, the position goes on by itself.
    glib::timeout_add_seconds_local(1, {
        let control = control.clone();
        move || {
            if control.closed.get() {
                return glib::ControlFlow::Break;
            }
            control.show_position();
            glib::ControlFlow::Continue
        }
    });

    control.show(session.clone());
    dialog.present(Some(parent));
}

impl Panel {
    /// Takes over what is told of the session now; without it the
    /// session is over, and so is controlling it.
    fn update(self: &Rc<Self>) {
        if self.closed.get() {
            return;
        }
        let session = self
            .link
            .sessions()
            .into_iter()
            .find(|session| session.queue_id() == self.queue);
        match session {
            Some(session) => self.show(session),
            None => {
                self.closed.set(true);
                self.dialog.close();
            }
        }
    }

    fn show(self: &Rc<Self>, session: Session) {
        self.title.set_text(&title(&session));
        self.subtitle.set_text(&describe(&self.link, &session));
        let playing = session.play_state == PlayState::Playing;
        self.play.set_icon_name(if playing {
            "media-playback-pause-symbolic"
        } else {
            "media-playback-start-symbolic"
        });
        self.play.set_tooltip_text(Some(&if playing {
            gettext("Pause")
        } else {
            gettext("Play")
        }));

        let held = self.held.get().is_some_and(|until| Instant::now() < until);
        self.setting.set(true);
        self.position
            .set_range(0.0, session.duration.unwrap_or(0).max(1) as f64);
        self.position.set_sensitive(session.duration.is_some());
        if let (Some(volume), false) = (session.volume, held) {
            self.volume.set_value(f64::from(volume));
        }
        self.setting.set(false);
        self.volume_box.set_visible(session.volume.is_some());

        self.repeat.set_visible(session.repeat_mode.is_some());
        let repeat = session.repeat_mode.unwrap_or_default();
        self.repeat.set_icon_name(if repeat == Repeat::One {
            "media-playlist-repeat-song-symbolic"
        } else {
            "media-playlist-repeat-symbolic"
        });
        if repeat == Repeat::None {
            self.repeat.remove_css_class("accent");
        } else {
            self.repeat.add_css_class("accent");
        }

        // Playing along needs a player the server can tell from others;
        // fetching, one of the user's own that plays it.
        self.along.set_visible(self.link.shares());
        self.along
            .set_sensitive(self.link.following() != Some(self.queue));
        self.fetch.set_visible(self.link.can_fetch(&session));

        if *self.artwork.borrow() != session.artwork {
            self.artwork.replace(session.artwork.clone());
            self.cover.set_paintable(gtk::gdk::Paintable::NONE);
            self.cover.set_visible(session.artwork.is_some());
            let weak = Rc::downgrade(self);
            let wanted = session.artwork.clone();
            load_artwork(&self.link, &session, move |texture| {
                if let Some(control) = weak.upgrade() {
                    if *control.artwork.borrow() == wanted {
                        control.cover.set_paintable(Some(texture));
                    }
                }
            });
        }
        let entry_changed = *self.entry.borrow() != session.entry;
        self.entry.replace(session.entry.clone());
        self.shown.replace(Some((session, Instant::now())));
        self.show_position();
        if entry_changed {
            self.load_queue();
        }
    }

    /// Where the player is by now: what it last told, and the time since
    /// while it plays.
    fn show_position(&self) {
        let shown = self.shown.borrow();
        let Some((session, told)) = shown.as_ref() else {
            return;
        };
        let mut position = session.progress;
        if session.play_state == PlayState::Playing {
            position += told.elapsed().as_millis() as u64;
        }
        let duration = session.duration.unwrap_or(0);
        if duration > 0 {
            position = position.min(duration);
        }
        let held = self.held.get().is_some_and(|until| Instant::now() < until);
        if !held {
            self.setting.set(true);
            self.position.set_value(position as f64);
            self.setting.set(false);
            self.elapsed.set_text(&util::format_duration(position));
        }
        self.remaining
            .set_text(&util::format_duration(duration.saturating_sub(position)));
    }

    /// Fetches the queue and lists it.
    fn load_queue(self: &Rc<Self>) {
        let Some((session, _)) = self.shown.borrow().clone() else {
            return;
        };
        let weak = Rc::downgrade(self);
        let link = self.link.clone();
        glib::spawn_future_local(async move {
            let fetched = link.queue_of(&session).await;
            let Some(control) = weak.upgrade() else {
                return;
            };
            match fetched {
                Some(Ok(fetched)) => control.show_queue(&fetched.items),
                Some(Err(err)) => {
                    log::debug!("Could not fetch the queue of the other player: {err}")
                }
                // The player did not say which queue it plays.
                None => control.show_queue(&[]),
            }
        });
    }

    fn show_queue(self: &Rc<Self>, items: &[Item]) {
        clear_list(&self.entries);
        self.queue_heading.set_visible(!items.is_empty());
        let playing = self
            .shown
            .borrow()
            .as_ref()
            .and_then(|(session, _)| self.link.entry_of(session));
        let edits = self.link.edits_queues();
        for item in items {
            let Some(entry) = item.play_queue_item_id else {
                continue;
            };
            let current = Some(entry) == playing;
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&item.title))
                .subtitle(glib::markup_escape_text(
                    item.grandparent_title.as_deref().unwrap_or_default(),
                ))
                .title_lines(1)
                .subtitle_lines(1)
                .activatable(!current)
                .build();
            if current {
                row.add_prefix(&gtk::Image::from_icon_name("media-playback-start-symbolic"));
            } else if edits {
                let remove = gtk::Button::builder()
                    .icon_name("list-remove-symbolic")
                    .tooltip_text(gettext("Remove from the play queue"))
                    .valign(gtk::Align::Center)
                    .build();
                remove.add_css_class("flat");
                remove.connect_clicked({
                    let weak = Rc::downgrade(self);
                    move |_| {
                        if let Some(control) = weak.upgrade() {
                            control.remove(entry);
                        }
                    }
                });
                row.add_suffix(&remove);
            }
            row.connect_activated({
                let (weak, item) = (Rc::downgrade(self), item.clone());
                move |_| {
                    let Some(control) = weak.upgrade() else {
                        return;
                    };
                    let shown = control.shown.borrow().clone();
                    if let Some((session, _)) = shown {
                        control.link.skip_to(&session, &item);
                    }
                }
            });
            self.entries.append(&row);
        }
    }

    fn remove(self: &Rc<Self>, entry: ItemId) {
        let Some(server) = self.link.server() else {
            return;
        };
        let queue = self.queue;
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let removed = runtime::run(async move {
                let left = server.remove_from_play_queue(queue, entry).await?;
                // The player itself has to hear that its queue changed.
                server.send_command(queue, &Control::QueueChanged).await?;
                Ok::<_, girens_model::Error>(left)
            })
            .await;
            match (weak.upgrade(), removed) {
                (Some(control), Ok(left)) => control.show_queue(&left.items),
                (_, Err(err)) => {
                    crate::notify::failure(&gettext("Could not change the play queue"), &err)
                }
                _ => {}
            }
        });
    }
}

// Something to play elsewhere

/// Asks where to play the item with this rating key: on another player of
/// the user, or after what plays in a session that may be controlled.
pub fn present_send_to(parent: &impl IsA<gtk::Widget>, key: ItemId) {
    let Some(link) = Link::current().filter(|link| link.backend().is_some()) else {
        return;
    };
    let own = link.own_device();
    let devices: Vec<Device> = link
        .devices()
        .into_iter()
        .filter(|device| device.online && Some(&device.id) != own.as_ref())
        .collect();
    let sessions: Vec<Session> = link
        .sessions()
        .into_iter()
        .filter(|session| {
            session.activity == Activity::Playback
                && session.controllable
                && !link.is_own(session)
                && link.knows_queue(session)
        })
        .collect();
    if devices.is_empty() && sessions.is_empty() {
        crate::notify::message(&gettext("No other device is on"));
        return;
    }

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_top(6)
        .margin_bottom(18)
        .margin_start(18)
        .margin_end(18)
        .build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&content));
    let dialog = adw::Dialog::builder()
        .title(gettext("Play on another device"))
        .content_width(400)
        .child(&view)
        .build();

    if !devices.is_empty() {
        content.append(&heading(&gettext("Play on")));
        let list = boxed_list();
        for device in devices {
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&device.name))
                .activatable(true)
                .build();
            row.add_suffix(&gtk::Image::from_icon_name("media-playback-start-symbolic"));
            row.connect_activated({
                let (link, dialog) = (link.clone(), dialog.downgrade());
                move |_| {
                    link.play_on(&device.id, key);
                    if let Some(dialog) = dialog.upgrade() {
                        dialog.close();
                    }
                }
            });
            list.append(&row);
        }
        content.append(&list);
    }
    if !sessions.is_empty() {
        content.append(&heading(&gettext("Add to the play queue of")));
        let list = boxed_list();
        for session in sessions {
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&title(&session)))
                .subtitle(glib::markup_escape_text(&describe(&link, &session)))
                .title_lines(1)
                .activatable(true)
                .build();
            row.add_suffix(&gtk::Image::from_icon_name("list-add-symbolic"));
            row.connect_activated({
                let (link, dialog) = (link.clone(), dialog.downgrade());
                move |_| {
                    add_to_session(&link, &session, key);
                    if let Some(dialog) = dialog.upgrade() {
                        dialog.close();
                    }
                }
            });
            list.append(&row);
        }
        content.append(&list);
    }
    dialog.present(Some(parent));
}

fn add_to_session(link: &Link, session: &Session, key: ItemId) {
    let (link, session) = (link.clone(), session.clone());
    glib::spawn_future_local(async move {
        match link.add_to_queue(&session, key).await {
            Ok(_) => crate::notify::message(&gettext("Added to the play queue")),
            Err(err) => {
                crate::notify::failure(&gettext("Could not add to the play queue"), &err)
            }
        }
    });
}

// What plays here

/// The choices for who may control one session, as the server names them;
/// the first follows what is set for all sessions.
const SESSION_SCOPES: [Option<&str>; 4] =
    [None, Some("PRIVATE"), Some("EVERYONE"), Some("ALLOWLIST")];

/// Shows who plays along with what plays here, to send them away, and
/// who may control this one session.
pub fn present_own_session(parent: &gtk::Widget, link: &Link, session: &Session) {
    let Some(server) = link.server() else {
        return;
    };
    let queue = session.queue_id();
    let page = adw::PreferencesPage::new();

    let followers = adw::PreferencesGroup::builder()
        .title(gettext("Playing along"))
        .build();
    page.add(&followers);
    let rows: Rc<RefCell<Vec<adw::ActionRow>>> = Rc::default();
    let load: Rc<dyn Fn()> = Rc::new({
        let (server, followers, rows) = (server.clone(), followers.downgrade(), rows.clone());
        move || {
            let (server, followers, rows) = (server.clone(), followers.clone(), rows.clone());
            glib::spawn_future_local(async move {
                let listed = {
                    let server = server.clone();
                    runtime::run(async move { server.followers(queue).await }).await
                };
                let Some(group) = followers.upgrade() else {
                    return;
                };
                for row in rows.take() {
                    group.remove(&row);
                }
                let listed = listed.unwrap_or_else(|err| {
                    log::warn!("Could not ask who plays along: {err}");
                    Vec::new()
                });
                group.set_description(Some(&if listed.is_empty() {
                    gettext("Nobody plays along with this")
                } else {
                    String::new()
                }));
                for follower in listed {
                    let row = adw::ActionRow::builder()
                        .title(glib::markup_escape_text(
                            follower
                                .user_name
                                .as_deref()
                                .unwrap_or(&gettext("Unknown")),
                        ))
                        .subtitle(glib::markup_escape_text(
                            follower.device_name.as_deref().unwrap_or_default(),
                        ))
                        .build();
                    let away = gtk::Button::builder()
                        .label(gettext("Send away"))
                        .valign(gtk::Align::Center)
                        .build();
                    away.connect_clicked({
                        let (server, row) = (server.clone(), row.downgrade());
                        move |_| {
                            let (server, follower, row) =
                                (server.clone(), follower.clone(), row.clone());
                            glib::spawn_future_local(async move {
                                let removed = runtime::run(async move {
                                    server.remove_follower(queue, &follower).await
                                })
                                .await;
                                match (removed, row.upgrade()) {
                                    (Ok(()), Some(row)) => row.set_visible(false),
                                    (Err(err), _) => crate::notify::failure(
                                        &gettext("Could not send the device away"),
                                        &err,
                                    ),
                                    _ => {}
                                }
                            });
                        }
                    });
                    row.add_suffix(&away);
                    group.add(&row);
                    rows.borrow_mut().push(row);
                }
            });
        }
    });
    load();

    let control = adw::PreferencesGroup::builder()
        .title(gettext("Remote control"))
        .description(gettext("Who may control this session, until it ends."))
        .build();
    let scope = adw::ComboRow::builder()
        .title(gettext("May control"))
        .model(&gtk::StringList::new(&[
            &gettext("As set in the preferences"),
            &gettext("Only me"),
            &gettext("Everyone"),
            &gettext("People I choose"),
        ]))
        .build();
    control.add(&scope);
    page.add(&control);
    let people = adw::PreferencesGroup::builder()
        .title(gettext("People"))
        .visible(false)
        .build();
    page.add(&people);
    let chosen: Rc<RefCell<Vec<String>>> = Rc::default();

    let apply: Rc<dyn Fn()> = Rc::new({
        let (server, scope, chosen) = (server.clone(), scope.downgrade(), chosen.clone());
        move || {
            let Some(scope) = scope.upgrade() else {
                return;
            };
            let wanted = SESSION_SCOPES
                .get(scope.selected() as usize)
                .copied()
                .flatten();
            let (server, users) = (server.clone(), chosen.borrow().clone());
            glib::spawn_future_local(async move {
                let set = runtime::run(async move {
                    server.set_session_sharing(queue, wanted, &users).await
                })
                .await;
                if let Err(err) = set {
                    crate::notify::failure(&gettext("Could not set who may control"), &err);
                }
            });
        }
    });
    scope.connect_selected_notify({
        let (apply, people) = (apply.clone(), people.downgrade());
        move |scope| {
            if let Some(people) = people.upgrade() {
                people.set_visible(SESSION_SCOPES[scope.selected() as usize] == Some("ALLOWLIST"));
            }
            apply();
        }
    });
    // The people to choose from.
    glib::spawn_future_local({
        let (server, people, chosen, apply) =
            (server.clone(), people.downgrade(), chosen.clone(), apply.clone());
        async move {
            let Ok((_, users)) = runtime::run(async move { server.sharing().await }).await else {
                return;
            };
            let Some(people) = people.upgrade() else {
                return;
            };
            for user in users {
                let row = adw::SwitchRow::builder()
                    .title(glib::markup_escape_text(
                        user.name.as_deref().unwrap_or(&gettext("Unknown")),
                    ))
                    .build();
                row.connect_active_notify({
                    let (chosen, apply) = (chosen.clone(), apply.clone());
                    move |row| {
                        {
                            let mut chosen = chosen.borrow_mut();
                            chosen.retain(|id| *id != user.id);
                            if row.is_active() {
                                chosen.push(user.id.clone());
                            }
                        }
                        apply();
                    }
                });
                people.add(&row);
            }
        }
    });

    let dialog = adw::PreferencesDialog::builder()
        .title(gettext_f("Playing {}", &[&title(session)]))
        .content_height(480)
        .build();
    dialog.add(&page);
    // Who plays along changes while this is open.
    let listener = link.connect_changed({
        let (dialog, load) = (dialog.downgrade(), load.clone());
        let count = Cell::new(session.follower_count);
        let link = link.clone();
        move || {
            if dialog.upgrade().is_none_or(|dialog| dialog.parent().is_none()) {
                return;
            }
            let now = link
                .sessions()
                .iter()
                .find(|session| session.queue_id() == queue)
                .map_or(0, |session| session.follower_count);
            if count.replace(now) != now {
                load();
            }
        }
    });
    dialog.connect_closed({
        let link = link.clone();
        move |_| link.disconnect(listener)
    });
    dialog.present(Some(parent));
}

// Preferences

/// What the server calls each choice of who sees what the user plays.
const SEEN_BY: [&str; 3] = ["EVERYONE", "ALLOWLIST", "PRIVATE"];
/// And of who may control it.
const CONTROLLED_BY: [&str; 4] = ["PRIVATE", "SAME_AS_NOW_PLAYING", "EVERYONE", "ALLOWLIST"];

/// The pages of the preferences for the devices of the user and for who
/// may see and control what plays; none without a server that has those.
pub fn preferences_pages() -> Vec<adw::PreferencesPage> {
    let Some(link) = Link::current().filter(|link| link.server().is_some()) else {
        return Vec::new();
    };
    vec![devices_page(&link), sharing_page(&link)]
}

fn devices_page(link: &Link) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .name("devices")
        .title(gettext("Devices"))
        .icon_name("tv-symbolic")
        .build();
    let Some(server) = link.server() else {
        return page;
    };
    let own = link.own_device();

    let this = adw::PreferencesGroup::builder()
        .title(gettext("This device"))
        .description(gettext(
            "The name other devices show for this one, to play on it or to control it.",
        ))
        .build();
    let others = adw::PreferencesGroup::builder()
        .title(gettext("Other devices"))
        .build();
    page.add(&this);
    page.add(&others);

    let rename = |device: String, server: girens_ister::IsterServer| {
        move |row: &adw::EntryRow| {
            let name = row.text().trim().to_owned();
            if name.is_empty() {
                return;
            }
            let (server, device) = (server.clone(), device.clone());
            glib::spawn_future_local(async move {
                let renamed =
                    runtime::run(async move { server.rename_device(&device, &name).await }).await;
                if let Err(err) = renamed {
                    crate::notify::failure(&gettext("Could not rename the device"), &err);
                }
            });
        }
    };

    glib::spawn_future_local({
        let (this, others) = (this.downgrade(), others.downgrade());
        async move {
            let listed = {
                let server = server.clone();
                runtime::run(async move { server.devices().await }).await
            };
            let (Some(this), Some(others)) = (this.upgrade(), others.upgrade()) else {
                return;
            };
            let devices = match listed {
                Ok(devices) => devices,
                Err(err) => {
                    crate::notify::failure(&gettext("Could not load the devices"), &err);
                    return;
                }
            };
            let mut other_count = 0;
            for device in devices {
                let row = adw::EntryRow::builder()
                    .title(gettext("Name"))
                    .text(&device.name)
                    .show_apply_button(true)
                    .build();
                row.connect_apply(rename(device.id.clone(), server.clone()));
                if Some(&device.id) == own.as_ref() {
                    this.add(&row);
                    continue;
                }
                other_count += 1;
                row.set_title(&if device.online {
                    gettext("On now")
                } else {
                    gettext("Not on")
                });
                let remove = gtk::Button::builder()
                    .icon_name("user-trash-symbolic")
                    .tooltip_text(gettext("Forget this device"))
                    .valign(gtk::Align::Center)
                    .build();
                remove.add_css_class("flat");
                remove.connect_clicked({
                    let (server, row) = (server.clone(), row.downgrade());
                    move |_| {
                        let (server, device, row) = (server.clone(), device.id.clone(), row.clone());
                        glib::spawn_future_local(async move {
                            let removed =
                                runtime::run(async move { server.remove_device(&device).await })
                                    .await;
                            match (removed, row.upgrade()) {
                                (Ok(()), Some(row)) => row.set_visible(false),
                                (Err(err), _) => crate::notify::failure(
                                    &gettext("Could not forget the device"),
                                    &err,
                                ),
                                _ => {}
                            }
                        });
                    }
                });
                row.add_suffix(&remove);
                others.add(&row);
            }
            if other_count == 0 {
                others.set_description(Some(&gettext(
                    "No other device has signed in to this server yet.",
                )));
            }
        }
    });
    page
}

fn sharing_page(link: &Link) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .name("sharing")
        .title(gettext("Sharing"))
        .icon_name("system-users-symbolic")
        .build();
    let Some(server) = link.server() else {
        return page;
    };

    let seen = adw::ComboRow::builder()
        .title(gettext("Who sees what I play"))
        .model(&gtk::StringList::new(&[
            &gettext("Everyone"),
            &gettext("People I choose"),
            &gettext("Nobody"),
        ]))
        .build();
    let controlled = adw::ComboRow::builder()
        .title(gettext("Who may control what I play"))
        .subtitle(gettext("Whoever may control it may also play along."))
        .model(&gtk::StringList::new(&[
            &gettext("Only me"),
            &gettext("Whoever sees it"),
            &gettext("Everyone"),
            &gettext("People I choose"),
        ]))
        .build();
    let scopes = adw::PreferencesGroup::builder()
        .title(gettext("What I play"))
        .description(gettext(
            "Other people on this server can see what you play, and control it, as far as you let them.",
        ))
        .build();
    scopes.add(&seen);
    scopes.add(&controlled);
    let may_see = adw::PreferencesGroup::builder()
        .title(gettext("May see what I play"))
        .visible(false)
        .build();
    let may_control = adw::PreferencesGroup::builder()
        .title(gettext("May control what I play"))
        .visible(false)
        .build();
    page.add(&scopes);
    page.add(&may_see);
    page.add(&may_control);
    scopes.set_sensitive(false);

    // What is set, kept whole: the server takes all of it at once.
    let current: Rc<RefCell<Option<girens_ister::remote::Sharing>>> = Rc::default();
    let save: Rc<dyn Fn()> = Rc::new({
        let (server, current) = (server.clone(), current.clone());
        move || {
            let Some(sharing) = current.borrow().clone() else {
                return;
            };
            let server = server.clone();
            glib::spawn_future_local(async move {
                let saved = runtime::run(async move { server.set_sharing(&sharing).await }).await;
                if let Err(err) = saved {
                    crate::notify::failure(&gettext("Could not save who may see and control"), &err);
                }
            });
        }
    });

    glib::spawn_future_local({
        let (scopes, seen, controlled, may_see, may_control) = (
            scopes.downgrade(),
            seen.downgrade(),
            controlled.downgrade(),
            may_see.downgrade(),
            may_control.downgrade(),
        );
        async move {
            let loaded = {
                let server = server.clone();
                runtime::run(async move { server.sharing().await }).await
            };
            let (Some(scopes), Some(seen), Some(controlled), Some(may_see), Some(may_control)) = (
                scopes.upgrade(),
                seen.upgrade(),
                controlled.upgrade(),
                may_see.upgrade(),
                may_control.upgrade(),
            ) else {
                return;
            };
            let (sharing, users) = match loaded {
                Ok(loaded) => loaded,
                Err(err) => {
                    crate::notify::failure(
                        &gettext("Could not load who may see and control"),
                        &err,
                    );
                    return;
                }
            };
            let index = |names: &[&str], name: &str| {
                names.iter().position(|known| *known == name).unwrap_or(0) as u32
            };
            seen.set_selected(index(&SEEN_BY, &sharing.now_playing_scope));
            controlled.set_selected(index(&CONTROLLED_BY, &sharing.control_scope));
            may_see.set_visible(sharing.now_playing_scope == "ALLOWLIST");
            may_control.set_visible(sharing.control_scope == "ALLOWLIST");

            for user in &users {
                let name = user.name.clone().unwrap_or_else(|| gettext("Unknown"));
                for (group, sees) in [(&may_see, true), (&may_control, false)] {
                    let allowed = if sees {
                        &sharing.now_playing_allowed_user_ids
                    } else {
                        &sharing.control_allowed_user_ids
                    };
                    let row = adw::SwitchRow::builder()
                        .title(glib::markup_escape_text(&name))
                        .active(allowed.contains(&user.id))
                        .build();
                    row.connect_active_notify({
                        let (current, save, id) = (current.clone(), save.clone(), user.id.clone());
                        move |row| {
                            if let Some(sharing) = current.borrow_mut().as_mut() {
                                let allowed = if sees {
                                    &mut sharing.now_playing_allowed_user_ids
                                } else {
                                    &mut sharing.control_allowed_user_ids
                                };
                                allowed.retain(|known| *known != id);
                                if row.is_active() {
                                    allowed.push(id.clone());
                                }
                            }
                            save();
                        }
                    });
                    group.add(&row);
                }
            }
            if users.is_empty() {
                let nobody = gettext("Nobody else has signed in to this server yet.");
                may_see.set_description(Some(&nobody));
                may_control.set_description(Some(&nobody));
            }
            current.replace(Some(sharing));

            seen.connect_selected_notify({
                let (current, save, may_see) = (current.clone(), save.clone(), may_see.downgrade());
                move |row| {
                    let scope = SEEN_BY[(row.selected() as usize).min(SEEN_BY.len() - 1)];
                    if let Some(sharing) = current.borrow_mut().as_mut() {
                        sharing.now_playing_scope = scope.to_owned();
                    }
                    if let Some(may_see) = may_see.upgrade() {
                        may_see.set_visible(scope == "ALLOWLIST");
                    }
                    save();
                }
            });
            controlled.connect_selected_notify({
                let (current, save, may_control) =
                    (current.clone(), save.clone(), may_control.downgrade());
                move |row| {
                    let scope =
                        CONTROLLED_BY[(row.selected() as usize).min(CONTROLLED_BY.len() - 1)];
                    if let Some(sharing) = current.borrow_mut().as_mut() {
                        sharing.control_scope = scope.to_owned();
                    }
                    if let Some(may_control) = may_control.upgrade() {
                        may_control.set_visible(scope == "ALLOWLIST");
                    }
                    save();
                }
            });
            scopes.set_sensitive(true);
        }
    });
    page
}

#[cfg(debug_assertions)]
thread_local! {
    /// The button in the header bar, for [`debug`].
    static BUTTON: RefCell<glib::WeakRef<gtk::MenuButton>> = RefCell::default();
}

/// Opens what a step of `GIRENS_DEBUG_REMOTE` names: `popover` the list, `control` the remote
/// control of the first session that plays elsewhere, `own` who plays
/// along with what plays here, `sendto <key>` the choice of a device.
#[cfg(debug_assertions)]
pub fn debug(command: &str) {
    let (Some(link), Some(window)) = (
        Link::current(),
        gtk::gio::Application::default()
            .and_downcast::<gtk::Application>()
            .and_then(|application| application.active_window()),
    ) else {
        return;
    };
    let mut words = command.split_whitespace();
    let sessions = link.sessions();
    match (words.next(), words.next()) {
        (Some("popover"), _) => {
            let Some(button) = BUTTON.with(|known| known.borrow().upgrade()) else {
                return;
            };
            button.popup();
            // A popover is not part of a picture of the window, so it
            // gets one of its own: `GIRENS_DEBUG_POPOVER=<file>`.
            let Ok(path) = std::env::var("GIRENS_DEBUG_POPOVER") else {
                return;
            };
            glib::timeout_add_local_once(Duration::from_secs(2), move || {
                let Some(popover) = button.popover() else {
                    return;
                };
                let snapshot = gtk::Snapshot::new();
                gtk::WidgetPaintable::new(Some(&popover)).snapshot(
                    &snapshot,
                    popover.width().into(),
                    popover.height().into(),
                );
                let texture = snapshot.to_node().and_then(|node| {
                    Some(popover.native()?.renderer()?.render_texture(&node, None))
                });
                if let Some(texture) = texture {
                    let _ = texture.save_to_png(&path);
                }
            });
        }
        (Some("control"), _) => {
            let mut others: Vec<_> = sessions.iter().filter(|session| !link.is_own(session)).collect();
            others.sort_by_key(|session| session.play_state != PlayState::Playing);
            if let Some(session) = others.first() {
                present_control(window.upcast_ref(), &link, session);
            }
        }
        (Some("own"), _) => {
            if let Some(session) = sessions.iter().find(|session| link.is_own(session)) {
                present_own_session(window.upcast_ref(), &link, session);
            }
        }
        (Some("sendto"), Some(key)) => present_send_to(&window, ItemId::new(key)),
        _ => {}
    }
}
