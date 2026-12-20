//! The preferences dialog. Everything in it is stored in GSettings, which
//! the player reads.

use adw::prelude::*;
use gtk::{gio, glib};

use crate::config;
use crate::i18n::gettext;

/// Stored value of `transcode-media-to-resolution` for each choice.
const RESOLUTIONS: [(&str, &str); 4] = [
    ("1080p", "1920x1080"),
    ("720p", "1280x720"),
    ("480p", "854x480"),
    ("240p", "427x240"),
];

pub fn present(parent: &impl IsA<gtk::Widget>) {
    present_page(parent, None);
}

/// Opens the preferences at the page with this name (`devices` or
/// `sharing`), or at the first.
pub fn present_page(parent: &impl IsA<gtk::Widget>, page_name: Option<&str>) {
    let settings = gio::Settings::new(config::APP_ID);

    let music_clips = adw::SwitchRow::builder()
        .title(gettext("Prefer music clips"))
        .subtitle(gettext(
            "When playing music and the track has a music clip, play that instead of the audio.",
        ))
        .build();
    settings
        .bind("prefer-music-clips", &music_clips, "active")
        .build();

    let transcode = adw::SwitchRow::builder()
        .title(gettext("Transcode media"))
        .subtitle(gettext("Transcode media instead of playing directly."))
        .build();
    settings
        .bind("play-media-direct", &transcode, "active")
        .invert_boolean()
        .build();

    let labels: Vec<&str> = RESOLUTIONS.iter().map(|(label, _)| *label).collect();
    let resolution = adw::ComboRow::builder()
        .title(gettext("Resolution"))
        .model(&gtk::StringList::new(&labels))
        .build();
    let stored = settings.string("transcode-media-to-resolution");
    let selected = RESOLUTIONS
        .iter()
        .position(|(_, value)| *value == stored)
        .unwrap_or(0);
    resolution.set_selected(selected as u32);
    // Not every server lets the player choose what it converts to.
    let chooses = crate::session::Session::current()
        .server()
        .is_none_or(|server| server.supports(crate::backend::Feature::TranscodeResolution));
    if !chooses {
        resolution.set_sensitive(false);
        resolution.set_subtitle(&gettext("The server in use decides this itself"));
    }
    resolution.connect_selected_notify(glib::clone!(
        #[strong]
        settings,
        move |row| {
            let Some((_, value)) = RESOLUTIONS.get(row.selected() as usize) else {
                return;
            };
            if let Err(err) = settings.set_string("transcode-media-to-resolution", value) {
                log::warn!("Could not save the transcode resolution: {err}");
            }
        }
    ));
    // The resolution only matters while transcoding.
    transcode
        .bind_property("active", &resolution, "sensitive")
        .sync_create()
        .build();

    let playback = adw::PreferencesGroup::builder()
        .title(gettext("Playback"))
        .build();
    playback.add(&music_clips);
    playback.add(&transcode);
    playback.add(&resolution);

    let passthrough = adw::SwitchRow::builder()
        .title(gettext("Pass surround sound through"))
        .subtitle(gettext(
            "Send Dolby and DTS sound to the receiver as it is. The formats have to be enabled for the output in the sound settings of the system.",
        ))
        .build();
    settings
        .bind("audio-passthrough", &passthrough, "active")
        .build();
    playback.add(&passthrough);

    let ask_profile = adw::SwitchRow::builder()
        .title(gettext("Ask who is watching"))
        .subtitle(gettext(
            "Choose the profile of the Plex Home at every start, instead of continuing as the one used last.",
        ))
        .build();
    settings
        .bind("ask-profile-at-start", &ask_profile, "active")
        .build();
    let profiles = adw::PreferencesGroup::builder()
        .title(gettext("Profiles"))
        .build();
    profiles.add(&ask_profile);

    let page = adw::PreferencesPage::builder()
        .title(gettext("General"))
        .icon_name("preferences-system-symbolic")
        .build();
    page.add(&playback);
    page.add(&profiles);
    let dialog = adw::PreferencesDialog::builder()
        .title(gettext("Preferences"))
        // Room for all of it; the default cuts the last group in two.
        .content_height(520)
        .build();
    dialog.add(&page);
    // With a server that has them: the devices of the user, and who may
    // see and control what plays.
    for page in super::remote::preferences_pages() {
        dialog.add(&page);
    }
    if let Some(name) = page_name {
        dialog.set_visible_page_name(name);
    }
    dialog.present(Some(parent));
}
