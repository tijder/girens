//! Tests against a real server; run them with
//! `ISTER_URL=localhost:8080 ISTER_USER=ister ISTER_PASSWORD=ister cargo test -p girens-ister -- --ignored`.
//!
//! The password is traded for tokens directly, which only a development
//! provider allows; Girens itself signs in through the browser.

use std::sync::Arc;

use girens_ister::auth::{self, Provider};
use girens_ister::IsterServer;
use girens_model::model::ItemKind;
use girens_model::PlaybackState;

async fn connect() -> Option<IsterServer> {
    let (Ok(address), Ok(user), Ok(password)) = (
        std::env::var("ISTER_URL"),
        std::env::var("ISTER_USER"),
        std::env::var("ISTER_PASSWORD"),
    ) else {
        return None;
    };
    let http = reqwest::Client::new();
    let well_known = auth::discover(&http, &address).await.unwrap();
    let provider = Provider::fetch(&http, &well_known.openid_url).await.unwrap();
    let form = [
        ("grant_type", "password"),
        ("client_id", "ister"),
        ("username", user.as_str()),
        ("password", password.as_str()),
        ("scope", "openid"),
    ];
    let answer: serde_json::Value = http
        .post(&provider.token_endpoint)
        .form(&form)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let refresh = answer["refresh_token"].as_str().unwrap();
    let tokens = auth::refresh(&http, &provider, refresh).await.unwrap();
    let server = IsterServer::connect(
        http,
        well_known,
        provider,
        tokens,
        girens_ister::Player {
            languages: vec!["nld".into()],
            labels: girens_ister::Labels::default(),
            device: "6f1c2a0e-0000-4000-8000-00000000abcd".into(),
        },
        Arc::new(|_| {}),
    )
    .await
    .unwrap();
    // `ISTER_RECORD=<dir>` renews the test data of `tests/server.rs`.
    if let Ok(dir) = std::env::var("ISTER_RECORD") {
        server.record_into(std::path::Path::new(&dir));
    }
    Some(server)
}

#[tokio::test]
#[ignore = "needs ISTER_URL, ISTER_USER and ISTER_PASSWORD"]
async fn browse_a_real_server() {
    let Some(server) = connect().await else {
        return;
    };
    println!("{} as {:?}", server.machine_identifier(), server.user());
    let sections = server.sections().await.unwrap();
    assert!(!sections.is_empty());
    for section in &sections {
        let page = server.section_items(section.key, 0, 50, None).await.unwrap();
        println!("{} ({:?}): {} of {}", section.title, section.kind, page.items.len(), page.total);
        let Some(first) = page.items.first() else {
            continue;
        };
        let item = server.item(first.rating_key).await.unwrap();
        assert_eq!(item.title, first.title);
        match section.kind {
            ItemKind::Show => {
                let seasons = server.children(item.rating_key).await.unwrap();
                let episodes = server.children(seasons[0].rating_key).await.unwrap();
                let all = server.all_leaves(item.rating_key).await.unwrap();
                println!("  {}: {} seasons, {} episodes in the first, {} in all; watched {:?}/{:?}",
                    item.title, seasons.len(), episodes.len(), all.len(), item.viewed_leaf_count, item.leaf_count);
                let episode = server.item(episodes[0].rating_key).await.unwrap();
                println!("  {} {:?} {:?} thumb {:?}", episode.title, episode.season_episode(), episode.duration, episode.thumb);
                let season = server.item(seasons[0].rating_key).await.unwrap();
                assert_eq!(season.kind, ItemKind::Season);
            }
            // Books and podcasts are looked at below.
            ItemKind::Artist if !section.key.as_str().starts_with("artist-") => {}
            ItemKind::Artist => {
                let albums = server.children(item.rating_key).await.unwrap();
                let tracks = server.children(albums[0].rating_key).await.unwrap();
                let all = server.all_leaves(item.rating_key).await.unwrap();
                println!("  {}: {} albums, {} tracks on the first, {} in all", item.title, albums.len(), tracks.len(), all.len());
                let every_album = server.section_albums(section.key).await.unwrap();
                assert!(every_album.len() >= albums.len());
                let track = server.item(tracks[0].rating_key).await.unwrap();
                println!("  {} by {:?} on {:?}: {}", track.title, track.grandparent_title, track.parent_title,
                    server.stream_url(&track, true, false).unwrap().split("token=").next().unwrap());
            }
            _ => {
                let part = item.parts().next().unwrap();
                println!("  {} ({:?}): {} streams, cover {:?}", item.title, item.year, part.streams.len(),
                    item.thumb.as_deref().map(|thumb| server.image_url(thumb, 200, 300).split("token=").next().unwrap().to_owned()));
            }
        }
    }
    // A book to listen to, when the server has one.
    if let Some(books) = sections.iter().find(|section| section.key.as_str().starts_with("book-")) {
        let listed = server.section_items(books.key, 0, 50, None).await.unwrap();
        if let Some(book) = listed.items.first() {
            let book = server.item(book.rating_key).await.unwrap();
            let chapters = server.children(book.rating_key).await.unwrap();
            let chapter = server.item(chapters[0].rating_key).await.unwrap();
            println!("  {} by {:?}: {} chapters, first {:?} ({:?} ms)", book.title, book.parent_title,
                chapters.len(), chapter.title, chapter.duration);
            let queue = server.create_play_queue(&book, Some(&chapters[1]), false).await.unwrap();
            let index = queue.selected_index().unwrap();
            assert_eq!(queue.items[index].rating_key, chapters[1].rating_key);
            let master = reqwest::get(server.stream_url(&chapter, true, false).unwrap()).await.unwrap();
            assert!(master.status().is_success());
        }
    }
    // A podcast, when the server has one with episodes it fetched.
    if let Some(podcasts) = sections.iter().find(|section| section.key.as_str().starts_with("podcast-")) {
        let listed = server.section_items(podcasts.key, 0, 50, None).await.unwrap();
        if let Some(podcast) = listed.items.first() {
            let podcast = server.item(podcast.rating_key).await.unwrap();
            let episodes = server.children(podcast.rating_key).await.unwrap();
            println!("  {}: {} episodes, first {:?}", podcast.title, episodes.len(),
                episodes.first().map(|episode| &episode.title));
            if let Some(first) = episodes.first() {
                assert_eq!(Some(episodes.len() as u32), podcast.leaf_count);
                let episode = server.item(first.rating_key).await.unwrap();
                assert_eq!(episode.kind, ItemKind::Track);
                let queue = server.create_play_queue(&podcast, Some(first), false).await.unwrap();
                let index = queue.selected_index().unwrap();
                assert_eq!(queue.items[index].rating_key, first.rating_key);
                let master = reqwest::get(server.stream_url(&episode, true, false).unwrap()).await.unwrap();
                assert!(master.status().is_success(), "{}", master.status());
            }
        }
    }
    println!("recently added: {}", server.recently_added().await.unwrap().len());
    println!("on deck: {}", server.on_deck().await.unwrap().len());
    println!("playlists: {}", server.playlists().await.unwrap().len());
    for kind in [ItemKind::Movie, ItemKind::Show, ItemKind::Album, ItemKind::Track] {
        println!("search {kind:?}: {}", server.search("a", kind, 10).await.unwrap().len());
    }
}

#[tokio::test]
#[ignore = "needs ISTER_URL, ISTER_USER and ISTER_PASSWORD; changes what was watched"]
async fn play_and_mark_on_a_real_server() {
    let Some(server) = connect().await else {
        return;
    };
    let sections = server.sections().await.unwrap();
    let movies = sections.iter().find(|section| section.kind == ItemKind::Movie).unwrap();
    let movie = server.section_items(movies.key, 0, 5, None).await.unwrap().items.remove(0);

    let queue = server.create_play_queue(&movie, None, false).await.unwrap();
    let playing = &queue.items[queue.selected_index().unwrap_or(0)];
    assert_eq!(playing.rating_key, movie.rating_key);
    let loaded = server.item(movie.rating_key).await.unwrap();
    let url = server.stream_url(&loaded, true, false).unwrap();
    let master = reqwest::get(&url).await.unwrap();
    assert!(master.status().is_success(), "{}", master.status());
    assert!(master.text().await.unwrap().starts_with("#EXTM3U"));

    server.mark_watched(movie.rating_key).await.unwrap();
    assert!(server.item(movie.rating_key).await.unwrap().is_watched());
    server.mark_unwatched(movie.rating_key).await.unwrap();
    let cleared = server.item(movie.rating_key).await.unwrap();
    assert!(!cleared.is_watched());
    assert_eq!(cleared.view_offset, 0);

    server.rate(movie.rating_key, 8.0).await.unwrap();
    assert_eq!(server.item(movie.rating_key).await.unwrap().user_rating, Some(8.0));
    server.rate(movie.rating_key, 0.0).await.unwrap();
    assert_eq!(server.item(movie.rating_key).await.unwrap().user_rating, None);

    // A show plays from the chosen episode on, and can be reshuffled.
    let shows = sections.iter().find(|section| section.kind == ItemKind::Show).unwrap();
    let show = server.section_items(shows.key, 0, 5, None).await.unwrap().items.remove(0);
    let episodes = server.all_leaves(show.rating_key).await.unwrap();
    let queue = server.create_play_queue(&episodes[3], None, false).await.unwrap();
    let index = queue.selected_index().unwrap();
    assert_eq!(queue.items[index].rating_key, episodes[3].rating_key);
    assert_eq!(queue.items[index + 1].rating_key, episodes[4].rating_key);
    let again = server.refresh_play_queue(queue.id).await.unwrap();
    assert_eq!(again.items.len(), queue.items.len());
    let shuffled = server.shuffle_play_queue(queue.id, true).await.unwrap();
    assert!(shuffled.shuffled);

    // A whole show is marked episode by episode.
    server.mark_watched(show.rating_key).await.unwrap();
    let watched = server.item(show.rating_key).await.unwrap();
    assert_eq!(watched.viewed_leaf_count, watched.leaf_count);
    assert!(watched.is_watched());
    server.mark_unwatched(show.rating_key).await.unwrap();
    assert_eq!(server.item(show.rating_key).await.unwrap().viewed_leaf_count, Some(0));

    // The server keeps a position from a minute in until a minute before
    // the end, which only the episodes of the test data are long enough for.
    let playing = &queue.items[index];
    server.update_timeline(playing, 70_000, PlaybackState::Playing, None, &Default::default()).await.unwrap();
    server.update_timeline(playing, 75_000, PlaybackState::Stopped, None, &Default::default()).await.unwrap();
    let resumed = server.item(playing.rating_key).await.unwrap();
    assert_eq!(resumed.view_offset, 75_000);
    assert!(server.on_deck().await.unwrap().iter().any(|item| item.rating_key == playing.rating_key));
    server.mark_unwatched(playing.rating_key).await.unwrap();
    assert_eq!(server.item(playing.rating_key).await.unwrap().view_offset, 0);
}

async fn told<T: serde::de::DeserializeOwned>(
    subscription: &mut girens_ister::live::Subscription<T>,
) -> girens_ister::live::Update<T> {
    tokio::time::timeout(std::time::Duration::from_secs(15), subscription.next())
        .await
        .expect("the server tells in time")
        .expect("the subscription is not refused")
}

#[tokio::test]
#[ignore = "needs ISTER_URL, ISTER_USER and ISTER_PASSWORD; registers a device and plays"]
async fn devices_commands_and_playing_along_on_a_real_server() {
    use girens_ister::live::Update;
    use girens_ister::remote::{CommandKind, Control, DeviceCommandKind, Followed, Repeat, Report};

    let Some(server) = connect().await else {
        return;
    };
    let own = server.device_id().unwrap().to_owned();
    // What an earlier run that broke off left behind.
    server.remove_device(&own).await.unwrap();
    let device = server.register_device("Girens test").await.unwrap();
    assert_eq!((device.id.as_str(), device.name.as_str()), (own.as_str(), "Girens test"));
    assert!(server.ping_device().await.unwrap());
    server.rename_device(&own, "Girens renamed").await.unwrap();
    // Registering again keeps the name the user gave.
    assert_eq!(server.register_device("Girens test").await.unwrap().name, "Girens renamed");
    let devices = server.devices().await.unwrap();
    let listed = devices.iter().find(|device| device.id == own).unwrap();
    assert!(listed.online);
    assert_eq!(listed.name, "Girens renamed");

    assert!(server.sync_clock().await);
    let server_time = server.server_time(std::time::Duration::ZERO).unwrap();
    assert!(server_time > 1.7e12);

    // Something plays, and says how loud and where it is.
    let sections = server.sections().await.unwrap();
    let shows = sections.iter().find(|section| section.kind == ItemKind::Show).unwrap();
    let show = server.section_items(shows.key, 0, 5, None).await.unwrap().items.remove(0);
    let episodes = server.all_leaves(show.rating_key).await.unwrap();
    let queue = server.create_play_queue(&episodes[1], None, false).await.unwrap();
    let playing = &queue.items[queue.selected_index().unwrap()];

    let mut sessions = server.watch_sessions().await;
    assert_eq!(told(&mut sessions).await, Update::Resumed);
    let report = Report {
        volume: Some(40),
        repeat: Some(Repeat::One),
        sampled: Some(std::time::Instant::now()),
    };
    server.update_timeline(playing, 70_000, PlaybackState::Playing, None, &report).await.unwrap();
    let session = loop {
        let Update::Item(list) = told(&mut sessions).await else {
            continue;
        };
        if let Some(session) = list.into_iter().find(|session| session.queue == queue.id.as_str()) {
            break session;
        }
    };
    assert_eq!(session.entry_id(), playing.play_queue_item_id);
    assert_eq!(session.device_id.as_deref(), Some(own.as_str()));
    assert_eq!(session.device_name.as_deref(), Some("Girens renamed"));
    let knows_volume = server.knows_volume().await;
    println!("the server knows of the volume: {knows_volume}");
    assert_eq!(session.volume, knows_volume.then_some(40));
    assert_eq!(server.send_command(queue.id, &Control::Volume(30)).await.unwrap(), knows_volume);
    assert_eq!(session.repeat_mode, Some(Repeat::One));
    assert_eq!(session.anchor_position_ms, Some(70_000));
    assert!((session.anchor_server_time_ms.unwrap() - server_time).abs() < 60_000.0);
    assert!(session.controllable);
    assert_eq!(server.session_item(&session), Some(playing.rating_key));
    assert!(server.sessions().await.unwrap().iter().any(|other| other.queue == session.queue));

    // A command reaches whoever listens for the queue.
    let mut commands = server.watch_commands(queue.id).await;
    assert_eq!(told(&mut commands).await, Update::Resumed);
    // The server needs a moment to take the subscription.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(server.send_command(queue.id, &Control::Seek(90_000)).await.unwrap());
    let Update::Item(command) = told(&mut commands).await else {
        panic!("a command was expected");
    };
    assert_eq!((command.kind, command.position), (CommandKind::Seek, Some(90_000)));
    let next = queue.items[queue.selected_index().unwrap() + 1].play_queue_item_id.unwrap();
    assert!(server.send_command(queue.id, &Control::SkipTo(next)).await.unwrap());
    let Update::Item(command) = told(&mut commands).await else {
        panic!("a command was expected");
    };
    assert_eq!(command.kind, CommandKind::SkipToItem);
    assert_eq!(command.entry.as_deref(), next.as_str().split_once(':').map(|(_, entry)| entry));

    // Playing along, and being sent away.
    assert_eq!(server.follow(queue.id, true).await.unwrap(), Followed::Ok);
    let followers = server.followers(queue.id).await.unwrap();
    assert_eq!(followers.len(), 1);
    assert_eq!(followers[0].device_id, own);
    server.remove_follower(queue.id, &followers[0]).await.unwrap();
    let Update::Item(command) = told(&mut commands).await else {
        panic!("a command was expected");
    };
    assert_eq!(command.kind, CommandKind::StopFollow);
    assert_eq!(command.target_device_id.as_deref(), Some(own.as_str()));

    // A command for the device itself.
    let mut orders = server.watch_device().unwrap();
    assert_eq!(told(&mut orders).await, Update::Resumed);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert!(server.play_on(&own, &episodes[2], None).await.unwrap());
    let Update::Item(order) = told(&mut orders).await else {
        panic!("a command was expected");
    };
    assert_eq!(order.kind, DeviceCommandKind::PlayMedia);
    let started = server
        .play_queue_for(
            order.media_type.as_deref().unwrap(),
            order.media_id.as_deref().unwrap(),
            order.start_id.as_deref(),
        )
        .await
        .unwrap();
    let first = &started.items[started.selected_index().unwrap()];
    assert_eq!(first.rating_key, episodes[2].rating_key);
    assert!(server.take_over_on(&own, queue.id, 80_000).await.unwrap());
    let Update::Item(order) = told(&mut orders).await else {
        panic!("a command was expected");
    };
    assert_eq!(order.kind, DeviceCommandKind::TakeoverQueue);
    assert_eq!(order.queue.as_deref(), Some(queue.id.as_str()));
    assert_eq!(order.position, Some(80_000.0));

    // Who may see and control is read and written back as it was.
    let (sharing, _users) = server.sharing().await.unwrap();
    server.set_sharing(&sharing).await.unwrap();
    server.set_session_sharing(queue.id, Some("PRIVATE"), &[]).await.unwrap();
    server.set_session_sharing(queue.id, None, &[]).await.unwrap();

    assert!(server.send_command(queue.id, &Control::Stop).await.unwrap());
    server.update_timeline(playing, 75_000, PlaybackState::Stopped, None, &Default::default()).await.unwrap();
    server.mark_unwatched(playing.rating_key).await.unwrap();
    server.remove_device(&own).await.unwrap();
    assert!(!server.devices().await.unwrap().iter().any(|device| device.id == own));
}
