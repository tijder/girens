//! A cover tile: poster, title, watched badge, progress and context menu.

use girens_model::ItemId;
use std::cell::{Cell, RefCell};

use adw::subclass::prelude::*;
use girens_model::model::{Item, ItemKind};
use gtk::prelude::*;
use gtk::{gdk, gio, glib, CompositeTemplate};

use crate::i18n::gettext;
use crate::images;
use crate::session::Session;

mod imp {
    use super::*;

    #[derive(Default, CompositeTemplate)]
    #[template(resource = "/nl/g4d/Girens/cover_box.ui")]
    pub struct CoverBox {
        #[template_child]
        pub _title_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub _subtitle_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub _progress_bar: TemplateChild<gtk::ProgressBar>,
        #[template_child]
        pub _watched_image: TemplateChild<gtk::Image>,
        #[template_child]
        pub _cover_image: TemplateChild<gtk::Picture>,
        #[template_child]
        pub _cover_frame: TemplateChild<gtk::Box>,
        #[template_child]
        pub _placeholder_image: TemplateChild<gtk::Image>,
        #[template_child]
        pub popover_menu: TemplateChild<gtk::PopoverMenu>,
        #[template_child]
        pub _downloaded_image: TemplateChild<gtk::Image>,
        #[template_child]
        pub _menu_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub _long_press: TemplateChild<gtk::GestureLongPress>,
        #[template_child]
        pub _right_click: TemplateChild<gtk::GestureClick>,
        /// Inside a show page episodes show their own still and no link back.
        pub in_show_view: Cell<bool>,
        /// The shape of the picture of the item on show.
        pub shape: Cell<Shape>,
        /// Told whether the picture of a video turned out to be wider than
        /// tall, once it is loaded; see [`CoverBox::connect_picture_loaded`].
        pub on_picture_loaded: RefCell<Option<Box<dyn Fn(bool)>>>,
        pub image_task: RefCell<Option<glib::JoinHandle<()>>>,
        /// The item on show, kept for the context menu.
        pub item: RefCell<Option<Item>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for CoverBox {
        const NAME: &'static str = "cover_box";
        type Type = super::CoverBox;
        type ParentType = gtk::Button;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for CoverBox {
        fn constructed(&self) {
            self.parent_constructed();
            let cover = self.obj();

            self._long_press.connect_pressed(glib::clone!(
                #[weak]
                cover,
                move |gesture, x, y| {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    cover.show_menu(x, y);
                }
            ));
            // Reached from the keyboard only: the tile is a button itself and
            // takes every click on it, so its menu button never sees one.
            self._menu_button.connect_clicked(glib::clone!(
                #[weak]
                cover,
                move |_| cover.show_menu(16.0, 16.0)
            ));
            // Claiming a press on the menu button keeps the tile from
            // activating; the menu opens on release, like any button.
            let menu_click = gtk::GestureClick::new();
            menu_click.set_propagation_phase(gtk::PropagationPhase::Capture);
            menu_click.connect_pressed(glib::clone!(
                #[weak]
                cover,
                move |gesture, _, x, y| {
                    if cover.is_on_menu_button(x, y) {
                        gesture.set_state(gtk::EventSequenceState::Claimed);
                    }
                }
            ));
            menu_click.connect_released(glib::clone!(
                #[weak]
                cover,
                move |_, _, x, y| {
                    if cover.is_on_menu_button(x, y) {
                        cover.show_menu(16.0, 16.0);
                    }
                }
            ));
            cover.add_controller(menu_click);
            self._right_click.connect_released(glib::clone!(
                #[weak]
                cover,
                move |gesture, _, x, y| {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    cover.show_menu(x, y);
                }
            ));
        }

        fn dispose(&self) {
            self.obj().unbind();
        }
    }

    impl WidgetImpl for CoverBox {}
    impl ButtonImpl for CoverBox {}
}

glib::wrapper! {
    pub struct CoverBox(ObjectSubclass<imp::CoverBox>)
        @extends gtk::Button, gtk::Widget,
        @implements gtk::Accessible, gtk::Actionable, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for CoverBox {
    fn default() -> Self {
        glib::Object::new()
    }
}

/// The shape of the picture on a tile.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Shape {
    /// Taller than wide, like the poster of a film.
    #[default]
    Poster,
    /// Like the cover of an album.
    Square,
    /// A frame of a video. The tile is wider than the others, or little of
    /// the frame would be left.
    Wide,
}

impl Shape {
    /// Width and height of the picture on a tile of the usual `width`.
    pub fn size(self, width: i32) -> (i32, i32) {
        match self {
            Shape::Poster => (width, width * 3 / 2),
            Shape::Square => (width, width),
            Shape::Wide => (width * 8 / 5, width * 9 / 10),
        }
    }
}

/// What a tile shows for an item of each kind.
struct Presentation {
    title: String,
    subtitle: Option<String>,
    shape: Shape,
    /// `win.` action and its rating key.
    action: Option<(&'static str, ItemId)>,
    /// Cache key and server path of the image.
    image: Option<(ItemId, String)>,
}

fn present(item: &Item, in_show_view: bool) -> Presentation {
    let year = || item.year.map(|year| year.to_string());
    let parent = || item.parent_title.clone().unwrap_or_default();
    let own_image = || item.thumb.clone().map(|thumb| (item.rating_key, thumb));

    let (title, subtitle, shape) = match item.kind {
        // Among the episodes of its own season an episode is told by its
        // own name and picture; elsewhere by those of its show.
        ItemKind::Episode if in_show_view => (item.title.clone(), item.season_episode(), Shape::Wide),
        ItemKind::Episode => (
            item.grandparent_title.clone().unwrap_or_default(),
            Some(match item.season_episode() {
                Some(number) => format!("{number} - {}", item.title),
                None => item.title.clone(),
            }),
            Shape::Poster,
        ),
        ItemKind::Season => (parent(), Some(crate::util::season_name(item)), Shape::Poster),
        ItemKind::Album => (parent(), Some(item.title.clone()), Shape::Square),
        ItemKind::Artist | ItemKind::Playlist | ItemKind::Photo => {
            (item.title.clone(), None, Shape::Square)
        }
        _ => (item.title.clone(), year(), Shape::Poster),
    };

    let action = match item.kind {
        ItemKind::Episode | ItemKind::Movie | ItemKind::Clip => {
            Some(("win.play-item", item.rating_key))
        }
        ItemKind::Playlist => Some(("win.show-playlist-by-id", item.rating_key)),
        ItemKind::Photo if item.is_photo_album() => {
            Some(("win.show-photo-album-by-id", item.rating_key))
        }
        ItemKind::Photo => Some(("win.show-photo-by-id", item.rating_key)),
        ItemKind::Season => item
            .parent_rating_key
            .map(|key| ("win.show-show-by-id", key)),
        ItemKind::Show => Some(("win.show-show-by-id", item.rating_key)),
        ItemKind::Artist => Some(("win.show-artist-by-id", item.rating_key)),
        ItemKind::Album => Some(("win.show-album-by-id", item.rating_key)),
        _ => None,
    };

    let image = match item.kind {
        ItemKind::Playlist => item
            .composite
            .clone()
            .map(|composite| (item.rating_key, composite))
            .or_else(own_image),
        // Outside a show page an episode is shown with the poster of its show.
        ItemKind::Episode if !in_show_view => item
            .grandparent_rating_key
            .zip(item.grandparent_thumb.clone())
            .or_else(own_image),
        _ => own_image(),
    };

    Presentation {
        title,
        subtitle,
        shape,
        action,
        image,
    }
}

fn menu(item: &Item, in_show_view: bool) -> gio::Menu {
    let menu = gio::Menu::new();
    // Labels are passed translated: xgettext only finds literal
    // `gettext("…")` calls.
    let add = |label: &str, action: &str, key: ItemId| {
        let entry = gio::MenuItem::new(Some(label), None);
        entry.set_action_and_target_value(Some(action), Some(&key.as_str().to_variant()));
        menu.append_item(&entry);
    };
    let video = matches!(
        item.kind,
        ItemKind::Episode | ItemKind::Season | ItemKind::Show | ItemKind::Movie
    );
    let watched = item.is_watched();
    let started = item.view_offset != 0;

    if item.kind == ItemKind::Album {
        add(
            &gettext("Go to album view"),
            "win.show-album-by-id",
            item.rating_key,
        );
    }
    match item.kind {
        ItemKind::Artist => add(
            &gettext("Go to artist view"),
            "win.show-artist-by-id",
            item.rating_key,
        ),
        ItemKind::Album => {
            if let Some(artist) = item.parent_rating_key {
                add(
                    &gettext("Go to artist view"),
                    "win.show-artist-by-id",
                    artist,
                );
            }
        }
        _ => {}
    }
    if !in_show_view {
        let show = match item.kind {
            ItemKind::Episode => item.grandparent_rating_key,
            ItemKind::Season => item.parent_rating_key,
            ItemKind::Show => Some(item.rating_key),
            _ => None,
        };
        if let Some(show) = show {
            add(&gettext("Go to show view"), "win.show-show-by-id", show);
        }
    }
    if video && (!watched || started) {
        add(
            &gettext("Mark as Played"),
            "win.mark-as-played-by-id",
            item.rating_key,
        );
    }
    if video && (watched || started) {
        add(
            &gettext("Mark as Unplayed"),
            "win.mark-as-unplayed-by-id",
            item.rating_key,
        );
    }
    let offline = crate::sync::Sync::current().is_downloaded(item.rating_key);
    // Photos are looked at, not kept offline.
    let can_download = crate::session::Session::current().can_download();
    if !offline && can_download && item.kind != ItemKind::Photo {
        add(&gettext("Sync"), "win.sync-by-id", item.rating_key);
    }
    if matches!(
        item.kind,
        ItemKind::Album | ItemKind::Artist | ItemKind::Show | ItemKind::Playlist
    ) {
        add(&gettext("Shuffle"), "win.shuffle-by-id", item.rating_key);
    }
    if matches!(item.kind, ItemKind::Episode | ItemKind::Movie) && started {
        add(
            &gettext("Start from the beginning"),
            "win.play-item-from-beginning",
            item.rating_key,
        );
    }
    // What another player of the user can be told to start.
    if crate::remote::Link::tied()
        && matches!(
            item.kind,
            ItemKind::Movie
                | ItemKind::Show
                | ItemKind::Season
                | ItemKind::Episode
                | ItemKind::Album
                | ItemKind::Track
        )
    {
        add(
            &gettext("Play on another device…"),
            "win.play-on-by-id",
            item.rating_key,
        );
    }
    menu
}

impl CoverBox {
    pub fn new(in_show_view: bool) -> Self {
        let cover = Self::default();
        cover.set_in_show_view(in_show_view);
        cover
    }

    /// Whether the tile is among the episodes of one season, which changes
    /// how the next episode it is given is shown.
    pub fn set_in_show_view(&self, in_show_view: bool) {
        self.imp().in_show_view.set(in_show_view);
    }

    /// Has `callback` told, whenever the picture of a film or clip is
    /// loaded, whether it is wider than tall: a frame instead of a poster.
    pub fn connect_picture_loaded(&self, callback: impl Fn(bool) + 'static) {
        self.imp().on_picture_loaded.replace(Some(Box::new(callback)));
    }

    /// Gives the picture the size for tiles of `width`. With `wide`, what
    /// would be a poster is a frame of a video.
    pub fn resize(&self, width: i32, wide: bool) {
        let imp = self.imp();
        let shape = match imp.shape.get() {
            Shape::Poster if wide => Shape::Wide,
            shape => shape,
        };
        let (width, height) = shape.size(width);
        imp._cover_frame.set_size_request(width, height);
    }

    /// Shows `item`. A tile can be reused for another item at any time. See
    /// [`Self::resize`] for `width` and `wide`.
    pub fn set_item(&self, item: &Item, width: i32, wide: bool) {
        let imp = self.imp();
        self.unbind();
        self.set_sensitive(true);
        let in_show_view = imp.in_show_view.get();
        let presentation = present(item, in_show_view);

        imp._title_label.set_text(&presentation.title);
        imp._title_label.set_tooltip_text(Some(&presentation.title));
        // A film without a year keeps the line of it, so that the tiles of
        // a grid of films are equally tall.
        let keeps_line = matches!(item.kind, ItemKind::Movie | ItemKind::Clip);
        imp._subtitle_label
            .set_visible(presentation.subtitle.is_some() || keeps_line);
        match &presentation.subtitle {
            Some(subtitle) => {
                imp._subtitle_label.set_text(subtitle);
                imp._subtitle_label.set_tooltip_text(Some(subtitle));
            }
            None => {
                imp._subtitle_label.set_text("\u{a0}");
                imp._subtitle_label.set_tooltip_text(None);
            }
        }

        let playable = matches!(item.kind, ItemKind::Movie | ItemKind::Episode);
        match (playable && item.view_offset != 0, item.duration) {
            (true, Some(duration)) if duration > 0 => {
                imp._progress_bar
                    .set_fraction((item.view_offset as f64 / duration as f64).min(1.0));
                imp._progress_bar.set_visible(true);
            }
            _ => imp._progress_bar.set_visible(false),
        }

        let has_watched_state = !matches!(
            item.kind,
            ItemKind::Playlist | ItemKind::Album | ItemKind::Artist | ItemKind::Photo
        );
        // There is nothing to do with a photo but open it.
        imp._menu_button.set_visible(item.kind != ItemKind::Photo);
        imp._watched_image
            .set_visible(has_watched_state && !item.is_watched());

        match presentation.action {
            Some((action, key)) => {
                self.set_action_target_value(Some(&key.as_str().to_variant()));
                self.set_action_name(Some(action));
            }
            None => self.set_action_name(None),
        }
        // The menu is built when it is opened, see `show_menu`.
        imp.item.replace(Some(item.clone()));

        // Only films and clips come with a frame for a poster.
        let video = matches!(item.kind, ItemKind::Movie | ItemKind::Clip);
        imp.shape.set(presentation.shape);
        self.resize(width, wide && video);
        imp._downloaded_image
            .set_visible(crate::sync::Sync::current().is_downloaded(item.rating_key));

        imp._cover_image.set_paintable(gdk::Paintable::NONE);
        // Until the picture is there, and for an item that has none, the
        // tile shows what kind of thing it is.
        imp._placeholder_image.set_icon_name(Some(match item.kind {
            ItemKind::Show | ItemKind::Season | ItemKind::Episode => "video-display-symbolic",
            ItemKind::Artist | ItemKind::Album | ItemKind::Track => "audio-x-generic-symbolic",
            ItemKind::Playlist => "view-list-symbolic",
            ItemKind::Photo => "image-x-generic-symbolic",
            _ => "camera-video-symbolic",
        }));
        imp._placeholder_image.set_visible(true);
        let Some((key, thumb)) = presentation.image else {
            return;
        };
        let session = Session::current();
        let server = session.server();
        let machine = session.machine_identifier();
        let task = glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = cover)]
            self,
            async move {
                // Without a connection only covers that were seen before
                // are available.
                let texture = match (&server, &machine) {
                    (Some(server), _) => images::cover(server, key, &thumb).await,
                    (None, Some(machine)) => images::cached(machine, key).await,
                    (None, None) => None,
                };
                if let Some(texture) = texture {
                    let imp = cover.imp();
                    imp._cover_image.set_paintable(Some(&texture));
                    imp._placeholder_image.set_visible(false);
                    if video {
                        if let Some(callback) = imp.on_picture_loaded.borrow().as_ref() {
                            callback(texture.width() > texture.height() * 5 / 4);
                        }
                    }
                }
            }
        ));
        imp.image_task.replace(Some(task));
    }

    /// Shows an empty tile of the size of a real one with a picture of
    /// `shape`, for a list that is still loading.
    pub fn set_placeholder(&self, width: i32, shape: Shape) {
        let imp = self.imp();
        self.unbind();
        self.set_sensitive(false);
        self.set_action_name(None);
        imp.item.replace(None);

        // Empty labels keep their line, so the tile is as tall as a real one.
        for label in [&imp._title_label, &imp._subtitle_label] {
            label.set_text("\u{a0}");
            label.set_tooltip_text(None);
            label.set_visible(true);
        }
        imp._progress_bar.set_visible(false);
        imp._watched_image.set_visible(false);
        imp._downloaded_image.set_visible(false);
        imp._cover_image.set_paintable(gdk::Paintable::NONE);
        imp._placeholder_image.set_visible(false);
        imp.shape.set(shape);
        self.resize(width, false);
    }

    /// Stops loading the image of the current item.
    pub fn unbind(&self) {
        if let Some(task) = self.imp().image_task.take() {
            task.abort();
        }
    }

    /// Whether a point of the tile lies on its menu button.
    fn is_on_menu_button(&self, x: f64, y: f64) -> bool {
        let button = self.imp()._menu_button.upcast_ref::<gtk::Widget>();
        self.pick(x, y, gtk::PickFlags::DEFAULT)
            .is_some_and(|hit| &hit == button || hit.is_ancestor(button))
    }

    fn show_menu(&self, x: f64, y: f64) {
        let imp = self.imp();
        let Some(item) = imp.item.borrow().clone() else {
            return;
        };
        let popover = &imp.popover_menu;
        popover.set_menu_model(Some(&menu(&item, imp.in_show_view.get())));
        popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 10, 10)));
        popover.popup();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: ItemKind) -> Item {
        Item {
            rating_key: "1".into(),
            kind,
            title: "Title".into(),
            year: Some(2020),
            thumb: Some("/own".into()),
            ..Item::default()
        }
    }

    #[test]
    fn a_movie_plays_and_shows_its_year() {
        let tile = present(&item(ItemKind::Movie), false);
        assert_eq!((tile.title.as_str(), tile.subtitle.as_deref()), ("Title", Some("2020")));
        assert_eq!(tile.action, Some(("win.play-item", "1".into())));
        assert_eq!(tile.image, Some(("1".into(), "/own".into())));
    }

    #[test]
    fn an_episode_is_named_after_its_show_and_pictured_by_it() {
        let episode = Item {
            grandparent_title: Some("Show".into()),
            grandparent_rating_key: Some("9".into()),
            grandparent_thumb: Some("/show".into()),
            parent_index: Some(2),
            index: Some(5),
            ..item(ItemKind::Episode)
        };
        let tile = present(&episode, false);
        assert_eq!(tile.title, "Show");
        assert_eq!(tile.subtitle.as_deref(), Some("s02e05 - Title"));
        // Cached under the show, so that all its episodes share one file.
        assert_eq!(tile.image, Some(("9".into(), "/show".into())));
        assert_eq!(tile.action, Some(("win.play-item", "1".into())));
        // On the page of the show itself, its own still, and smaller.
        let in_show = present(&episode, true);
        assert_eq!(in_show.image, Some(("1".into(), "/own".into())));
        assert!(in_show.shape.size(200).1 < tile.shape.size(200).1);
        // Without a poster of the show, its own picture after all.
        let alone = Item {
            grandparent_thumb: None,
            ..episode
        };
        assert_eq!(present(&alone, false).image, Some(("1".into(), "/own".into())));
    }

    #[test]
    fn what_holds_other_things_opens_its_page() {
        let opens = |kind| present(&item(kind), false).action.map(|(action, _)| action);
        assert_eq!(opens(ItemKind::Show), Some("win.show-show-by-id"));
        assert_eq!(opens(ItemKind::Artist), Some("win.show-artist-by-id"));
        assert_eq!(opens(ItemKind::Album), Some("win.show-album-by-id"));
        assert_eq!(opens(ItemKind::Playlist), Some("win.show-playlist-by-id"));
        assert_eq!(opens(ItemKind::Track), None);
        // A season opens its show, when it knows which that is.
        let season = Item {
            parent_rating_key: Some("7".into()),
            parent_title: Some("Show".into()),
            ..item(ItemKind::Season)
        };
        let tile = present(&season, false);
        assert_eq!(tile.action, Some(("win.show-show-by-id", "7".into())));
        assert_eq!((tile.title.as_str(), tile.subtitle.as_deref()), ("Show", Some("Title")));
        assert_eq!(opens(ItemKind::Season), None);
    }

    #[test]
    fn a_playlist_is_pictured_by_what_is_in_it() {
        let playlist = Item {
            composite: Some("/composite".into()),
            ..item(ItemKind::Playlist)
        };
        assert_eq!(present(&playlist, false).image, Some(("1".into(), "/composite".into())));
        // A photo that holds no file is an album of photos.
        assert_eq!(
            present(&item(ItemKind::Photo), false).action,
            Some(("win.show-photo-album-by-id", "1".into()))
        );
    }
}
