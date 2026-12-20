//! MPRIS: lets the desktop show what is playing and control it (media keys,
//! the shell's media controls, `playerctl`).

use std::rc::Rc;

use girens_model::model::{Item, ItemKind};
use gtk::prelude::*;
use gtk::{gio, glib};
use mpris_server::{LoopStatus, Metadata, PlaybackStatus, Time, TrackId};

use crate::player::{Event, Player};
use crate::session::Session;
use crate::{config, images};

/// Bus name suffix; the Flatpak may own `org.mpris.MediaPlayer2.Girens`.
const BUS_NAME: &str = "Girens";

fn volume(settings: &gio::Settings) -> f64 {
    f64::from(settings.int("volume-level")) / 100.0
}

fn loop_status(repeat: bool) -> LoopStatus {
    if repeat {
        LoopStatus::Track
    } else {
        LoopStatus::None
    }
}

/// Registers the MPRIS service. Controllers can bring `window` to the
/// front, make it fullscreen and close it, which quits Girens.
pub fn start(player: &Player, window: &gtk::Window) {
    let player = player.clone();
    let window = window.downgrade();
    glib::spawn_future_local(async move {
        let settings = gio::Settings::new(config::APP_ID);
        let service = match mpris_server::Player::builder(BUS_NAME)
            .identity("Girens")
            .desktop_entry(config::APP_ID)
            .can_raise(true)
            .can_quit(true)
            .can_set_fullscreen(true)
            .volume(volume(&settings))
            .can_play(true)
            .can_pause(true)
            .can_seek(true)
            .can_control(true)
            .build()
            .await
        {
            Ok(service) => Rc::new(service),
            Err(err) => {
                log::warn!("MPRIS is unavailable: {err}");
                return;
            }
        };

        let target = window.clone();
        service.connect_raise(move |_| {
            if let Some(window) = target.upgrade() {
                window.present();
            }
        });
        let target = window.clone();
        service.connect_quit(move |_| {
            if let Some(window) = target.upgrade() {
                window.close();
            }
        });
        let target = window.clone();
        service.connect_set_fullscreen(move |_, fullscreen| {
            if let Some(window) = target.upgrade() {
                window.set_fullscreened(fullscreen);
            }
        });
        if let Some(window) = window.upgrade() {
            let reporting = service.clone();
            window.connect_fullscreened_notify(move |window| {
                let (service, fullscreen) = (reporting.clone(), window.is_fullscreen());
                glib::spawn_future_local(async move {
                    if let Err(err) = service.set_fullscreen(fullscreen).await {
                        log::warn!("Could not update MPRIS: {err}");
                    }
                });
            });
        }
        let controlled = player.clone();
        service.connect_play_pause(move |_| controlled.play_pause());
        let controlled = player.clone();
        service.connect_play(move |_| controlled.resume());
        let controlled = player.clone();
        service.connect_pause(move |_| controlled.pause());
        let controlled = player.clone();
        service.connect_stop(move |_| controlled.stop());
        let controlled = player.clone();
        service.connect_next(move |_| controlled.next());
        let controlled = player.clone();
        service.connect_previous(move |_| controlled.previous());
        let controlled = player.clone();
        service.connect_seek(move |_, offset| controlled.seek_by(offset.as_secs() as i32));
        let controlled = player.clone();
        service.connect_set_position(move |_, _, position| {
            controlled.seek_to(position.as_millis().max(0) as u64)
        });
        let controlled = player.clone();
        service.connect_set_shuffle(move |_, shuffle| controlled.set_shuffle(shuffle));
        let controlled = player.clone();
        service.connect_set_loop_status(move |_, status| {
            // The queue itself cannot loop; only the item that is playing.
            controlled.set_repeat(status != LoopStatus::None);
        });
        let stored = settings.clone();
        service.connect_set_volume(move |_, volume| {
            let percent = (volume * 100.0).round().clamp(0.0, 100.0) as i32;
            if let Err(err) = stored.set_int("volume-level", percent) {
                log::warn!("Could not save the volume: {err}");
            }
        });
        // The volume is also changed in the window.
        let reporting = service.clone();
        settings.connect_changed(Some("volume-level"), move |settings, _| {
            let (service, volume) = (reporting.clone(), volume(settings));
            glib::spawn_future_local(async move {
                if let Err(err) = service.set_volume(volume).await {
                    log::warn!("Could not update MPRIS: {err}");
                }
            });
        });

        let reporting = service.clone();
        let observed = player.clone();
        player.connect(move |event| {
            let (service, event, player) = (reporting.clone(), event.clone(), observed.clone());
            glib::spawn_future_local(async move {
                if let Err(err) = report(&service, &event, &player).await {
                    log::warn!("Could not update MPRIS: {err}");
                }
            });
        });

        service.run().await;
    });
}

async fn report(
    service: &mpris_server::Player,
    event: &Event,
    player: &Player,
) -> mpris_server::zbus::Result<()> {
    match event {
        Event::Started { item, .. } => {
            let known = metadata(item);
            let has_cover = known.art_url().is_some();
            service.set_metadata(known).await?;
            service.set_playback_status(PlaybackStatus::Playing).await?;
            service.set_can_go_next(player.has_next()).await?;
            service.set_can_go_previous(player.has_previous()).await?;
            service.set_shuffle(player.is_shuffled()).await?;
            // A cover that was never shown before is fetched now, and added
            // unless something else plays by then.
            if !has_cover && fetch_cover(item).await {
                let current = player.current_item().map(|current| current.rating_key);
                if current == Some(item.rating_key) {
                    service.set_metadata(metadata(item)).await?;
                }
            }
        }
        Event::Paused(paused) => {
            service
                .set_playback_status(if *paused {
                    PlaybackStatus::Paused
                } else {
                    PlaybackStatus::Playing
                })
                .await?;
        }
        Event::Position(position) => service.set_position(Time::from_millis(*position as i64)),
        Event::QueueChanged => {
            service.set_can_go_next(player.has_next()).await?;
            service.set_can_go_previous(player.has_previous()).await?;
            service.set_shuffle(player.is_shuffled()).await?;
        }
        Event::RepeatChanged(repeat) => service.set_loop_status(loop_status(*repeat)).await?,
        Event::SpeedChanged(speed) => service.set_rate(*speed).await?,
        Event::Busy(_)
        | Event::Loading(_)
        | Event::AskResume(_)
        | Event::Segment(_)
        | Event::Subtitles(_)
        | Event::Following(_)
        | Event::PassedThrough(_)
        | Event::StreamsChanged => {}
        Event::Stopped => {
            service.set_playback_status(PlaybackStatus::Stopped).await?;
            service.set_metadata(Metadata::new()).await?;
        }
    }
    Ok(())
}

fn metadata(item: &Item) -> Metadata {
    let mut builder = Metadata::builder().title(item.title.clone());
    // An object path takes no dashes, and the id may be a UUID.
    let key = item.rating_key.as_str().replace(|c: char| !c.is_ascii_alphanumeric(), "_");
    if let Ok(id) = TrackId::try_from(format!("/nl/g4d/Girens/track/{key}")) {
        builder = builder.trackid(id);
    }
    if let Some(duration) = item.duration {
        builder = builder.length(Time::from_millis(duration as i64));
    }
    match item.kind {
        ItemKind::Track => {
            if let Some(artist) = item.grandparent_title.clone() {
                builder = builder.artist([artist.clone()]).album_artist([artist]);
            }
            if let Some(album) = item.parent_title.clone() {
                builder = builder.album(album);
            }
        }
        ItemKind::Episode => {
            if let Some(show) = item.grandparent_title.clone() {
                builder = builder.artist([show]);
            }
            if let Some(season) = item.parent_title.clone() {
                builder = builder.album(season);
            }
        }
        _ => {}
    }
    if let Some(index) = item.index {
        builder = builder.track_number(index as i32);
    }
    builder = builder.use_count(item.view_count as i32);
    if let Some(rating) = item.user_rating {
        // Plex rates from 0 to 10, MPRIS from 0 to 1.
        builder = builder.user_rating(f64::from(rating) / 10.0);
    }
    if let Some(machine) = Session::current().machine_identifier() {
        if let Some(path) = images::cached_cover(&machine, cover_key(item)) {
            builder = builder.art_url(gio::File::for_path(path).uri().to_string());
        }
    }
    builder.build()
}

/// Covers are cached under the key of the item they belong to (the show
/// for an episode); see `views::media_box`.
fn cover_key(item: &Item) -> girens_model::ItemId {
    match item.kind {
        ItemKind::Episode => item.grandparent_rating_key.unwrap_or(item.rating_key),
        _ => item.rating_key,
    }
}

/// Fetches the cover of `item` into the cache; whether it is there now.
async fn fetch_cover(item: &Item) -> bool {
    let (Some(server), Some(thumb)) = (Session::current().server(), item.cover()) else {
        return false;
    };
    images::cover(&server, cover_key(item), thumb).await.is_some()
}
