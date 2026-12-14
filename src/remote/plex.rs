//! The link to the other players of a Plex server.
//!
//! Plex has no devices and sessions of its own for this: a player asks
//! the server for commands, which has the server list it among its
//! clients, and says what it plays in a timeline. What plays elsewhere is
//! read from the timelines of those clients and, for the owner of the
//! server, from its list of who plays what.

use std::collections::HashMap;

use girens_ister::remote::Repeat;
use girens_model::model::{Item, ItemKind};
use girens_model::PlayQueue;
use girens_plex::companion::{Command, Playing, Timeline};
use girens_plex::PlexServer;

use super::*;

/// Time between looks at what plays elsewhere, in steps of [`STEP`].
const LOOKS: u32 = 10;
const STEP: Duration = Duration::from_millis(500);
/// How often what plays here is told, in steps: to a remote control that
/// is there, and to nobody in particular.
const TOLD_WATCHED: u32 = 2;
const TOLD_UNWATCHED: u32 = 20;
/// A remote control that asked nothing for this long is taken to be gone.
const WATCHED: Duration = Duration::from_secs(120);

#[derive(Default)]
pub(super) struct PlexState {
    /// The play queue of each player that told of one.
    queues: HashMap<String, String>,
    /// The number of the last command that came in.
    command: u64,
    /// When a remote control last asked something.
    asked: Option<Instant>,
    /// Set when what plays here changed, to tell it at once.
    due: bool,
    /// Set to look at what plays elsewhere before it is time to.
    look: bool,
}

/// The name of the session of a player: Plex has none, and a player plays
/// one thing at a time.
fn session_name(player: &str) -> String {
    format!("plex-{player}")
}

fn kind_of(item: &Item) -> &'static str {
    if item.kind == ItemKind::Track {
        "music"
    } else {
        "video"
    }
}

fn repeat_number(repeat: Repeat) -> u8 {
    match repeat {
        Repeat::None => 0,
        Repeat::One => 1,
        Repeat::All => 2,
    }
}

fn repeat_of(number: u8) -> Repeat {
    match number {
        1 => Repeat::One,
        2 => Repeat::All,
        _ => Repeat::None,
    }
}

/// What a session shows of what plays: a title that says of which show or
/// artist it is, and the picture that goes with that.
struct Shown {
    title: Option<String>,
    artwork: Option<String>,
    duration: Option<u64>,
}

impl Shown {
    fn new(
        kind: &str,
        title: Option<String>,
        grandparent_title: Option<String>,
        thumbs: [Option<String>; 3],
        duration: Option<u64>,
    ) -> Self {
        let [thumb, parent_thumb, grandparent_thumb] = thumbs;
        let (title, artwork) = match kind {
            "episode" => (
                join_titles(grandparent_title, title),
                grandparent_thumb.or(thumb),
            ),
            "track" => (
                join_titles(grandparent_title, title),
                parent_thumb.or(thumb),
            ),
            _ => (title, thumb),
        };
        Self {
            title,
            artwork,
            duration,
        }
    }

    fn of_playing(playing: &Playing) -> Self {
        Self::new(
            &playing.kind,
            playing.title.clone(),
            playing.grandparent_title.clone(),
            [
                playing.thumb.clone(),
                playing.parent_thumb.clone(),
                playing.grandparent_thumb.clone(),
            ],
            playing.duration,
        )
    }

    fn of_item(item: &Item) -> Self {
        let kind = match item.kind {
            ItemKind::Episode => "episode",
            ItemKind::Track => "track",
            _ => "",
        };
        Self::new(
            kind,
            Some(item.title.clone()),
            item.grandparent_title.clone(),
            [
                item.thumb.clone(),
                item.parent_thumb.clone(),
                item.grandparent_thumb.clone(),
            ],
            item.duration,
        )
    }
}

fn join_titles(first: Option<String>, second: Option<String>) -> Option<String> {
    match (first, second) {
        (Some(first), Some(second)) => Some(format!("{first} – {second}")),
        (first, second) => first.or(second),
    }
}

impl Link {
    /// The Plex server this is tied to.
    pub fn plex(&self) -> Option<PlexServer> {
        self.inner.state.borrow().plex.clone()
    }

    pub(super) fn plex_tasks(&self, server: &PlexServer) -> Vec<glib::JoinHandle<()>> {
        vec![
            glib::spawn_future_local(self.clone().plex_hear(server.clone())),
            glib::spawn_future_local(self.clone().plex_look(server.clone())),
            glib::spawn_future_local(self.clone().plex_tell(server.clone())),
        ]
    }

    // Being controlled

    /// Asks the server for commands, over and over, and does them.
    async fn plex_hear(self, server: PlexServer) {
        let mut wait = 2;
        loop {
            let asked = Instant::now();
            let command = {
                let server = server.clone();
                runtime::run(async move { server.next_command().await }).await
            };
            match command {
                Ok(Some(command)) => {
                    wait = 2;
                    {
                        let mut state = self.inner.state.borrow_mut();
                        if let Ok(number) = command.id.parse() {
                            state.plex_state.command = number;
                        }
                        state.plex_state.asked = Some(Instant::now());
                        state.plex_state.due = true;
                    }
                    self.plex_command(&server, &command);
                    let server = server.clone();
                    let answered =
                        runtime::run(async move { server.answer_command(&command).await }).await;
                    if let Err(err) = answered {
                        log::debug!("Could not answer a remote control: {err}");
                    }
                }
                // The server waits for a command before it answers; one
                // that does not is not to be asked without end.
                Ok(None) if asked.elapsed() < Duration::from_secs(1) => {
                    glib::timeout_future_seconds(5).await;
                }
                Ok(None) => wait = 2,
                Err(err) => {
                    log::debug!("Could not ask the server for commands: {err}");
                    // A server that does not let this user be controlled
                    // will not change its mind soon.
                    if matches!(err, girens_model::Error::Unauthorized) {
                        wait = 600;
                    }
                    glib::timeout_future_seconds(wait).await;
                    wait = (wait * 2).min(600);
                }
            }
        }
    }

    fn plex_command(&self, server: &PlexServer, command: &Command) {
        let player = &self.inner.player;
        let path = command
            .path
            .strip_prefix("/player/")
            .unwrap_or(&command.path);
        match path {
            "playback/play" => player.apply(Transport::Play),
            "playback/pause" => player.apply(Transport::Pause),
            "playback/stop" => player.stop(),
            "playback/skipNext" => player.apply(Transport::Next),
            "playback/skipPrevious" => player.apply(Transport::Previous),
            "playback/stepForward" => player.seek_by(30),
            "playback/stepBack" => player.seek_by(-10),
            "playback/seekTo" => {
                if let Some(offset) = command.number("offset") {
                    player.apply(Transport::Seek(offset));
                }
            }
            "playback/skipTo" => {
                let entry = command.param("playQueueItemID").map(ItemId::new);
                let key = command.param("key");
                let index = player.queue_items().iter().position(|item| {
                    (entry.is_some() && item.play_queue_item_id == entry)
                        || (entry.is_none() && Some(item.key.as_str()) == key)
                });
                if let Some(index) = index {
                    player.apply(Transport::Index(index));
                }
            }
            "playback/setParameters" => {
                if let Some(volume) = command.number::<i32>("volume") {
                    player.set_volume(volume.clamp(0, 100));
                }
                if let Some(repeat) = command.number("repeat") {
                    player.set_repeat_mode(repeat_of(repeat));
                }
                if let Some(shuffle) = command.number::<u8>("shuffle") {
                    if (shuffle != 0) != player.is_shuffled() {
                        player.set_shuffle(shuffle != 0);
                    }
                }
            }
            "playback/refreshPlayQueue" => player.reload_queue(),
            "playback/playMedia" => self.plex_play_media(server, command),
            // Whoever asks anything is told what plays; there is nothing
            // more to subscribing.
            _ => {}
        }
    }

    /// Plays what a remote control asks for: an entry of a play queue, or
    /// just an item.
    fn plex_play_media(&self, server: &PlexServer, command: &Command) {
        let failed = || gettext("Could not play what another device asked for");
        // What is on another server cannot be played from this one.
        let elsewhere = command
            .param("machineIdentifier")
            .is_some_and(|machine| machine != server.machine_identifier());
        let Some(key) = command.param("key").filter(|_| !elsewhere) else {
            crate::notify::message(&failed());
            return;
        };
        let key = key.to_owned();
        let queue = command
            .param("containerKey")
            .and_then(|container| container.strip_prefix("/playQueues/"))
            .map(|queue| queue.split(['?', '/']).next().unwrap_or(queue))
            .filter(|queue| !queue.is_empty())
            .map(ItemId::new);
        let offset = command.number::<u64>("offset").unwrap_or(0);
        let (server, player) = (server.clone(), self.inner.player.clone());
        glib::spawn_future_local(async move {
            let wanted = key.clone();
            let fetched = runtime::run(async move {
                match queue {
                    Some(queue) => server.refresh_play_queue(queue).await,
                    None => {
                        let rating_key = key.rsplit('/').next().unwrap_or(&key);
                        let item = server.item(ItemId::new(rating_key)).await?;
                        plex_queue_for(&server, &item).await
                    }
                }
            })
            .await;
            match fetched {
                Ok(queue) => {
                    let entry = queue
                        .items
                        .iter()
                        .find(|item| item.key == wanted)
                        .and_then(|item| item.play_queue_item_id);
                    let mode = if offset > 0 {
                        StartMode::At(offset)
                    } else {
                        StartMode::Beginning
                    };
                    player.play_queue(queue, entry, mode, false);
                }
                Err(err) => crate::notify::failure(&failed(), &err),
            }
        });
    }

    /// What plays here, as a remote control is told it.
    fn plex_timeline(&self) -> Option<Timeline> {
        let player = &self.inner.player;
        if !player.is_playing() {
            return None;
        }
        let item = player.loaded_item()?;
        let (queue, entry) = match player.server_queue() {
            Some((queue, entry)) => (Some(queue.to_string()), entry.map(|entry| entry.to_string())),
            None => (None, None),
        };
        Some(Timeline {
            kind: kind_of(&item).to_owned(),
            paused: player.is_paused(),
            time: player
                .exact_position()
                .map_or(player.position(), |position| position.max(0.0) as u64),
            duration: item.duration.unwrap_or(0),
            rating_key: item.rating_key.to_string(),
            key: item.key.clone(),
            queue,
            entry,
            volume: Some(player.volume()),
            repeat: Some(repeat_number(player.repeat_mode())),
            shuffle: player.is_shuffled(),
        })
    }

    /// Tells the server what plays here: at once when it changed, often
    /// while a remote control is there, and now and then otherwise.
    async fn plex_tell(self, server: PlexServer) {
        let mut steps = 0;
        let mut told_playing = false;
        loop {
            glib::timeout_future(STEP).await;
            steps += 1;
            let (due, watched, command) = {
                let mut state = self.inner.state.borrow_mut();
                let plex = &mut state.plex_state;
                (
                    std::mem::take(&mut plex.due),
                    plex.asked.is_some_and(|asked| asked.elapsed() < WATCHED),
                    plex.command,
                )
            };
            let timeline = self.plex_timeline();
            let playing = timeline.is_some();
            let every = if watched { TOLD_WATCHED } else { TOLD_UNWATCHED };
            // That it stopped is told once; after that there is nothing
            // to tell.
            if !(playing && (due || steps >= every)) && playing == told_playing {
                continue;
            }
            steps = 0;
            told_playing = playing;
            let server = server.clone();
            let told = runtime::run(async move {
                server.tell_timeline(timeline.as_ref(), command).await
            })
            .await;
            if let Err(err) = told {
                log::debug!("Could not tell the server what plays: {err}");
            }
        }
    }

    pub(super) fn plex_player_event(&self, event: &Event) {
        if matches!(
            event,
            Event::Started { .. }
                | Event::Paused(_)
                | Event::QueueChanged
                | Event::RepeatChanged(_)
                | Event::Stopped
        ) {
            self.inner.state.borrow_mut().plex_state.due = true;
        }
    }

    // What plays elsewhere

    /// Keeps the lists of the other players and of what plays on them.
    async fn plex_look(self, server: PlexServer) {
        // What the items in the timelines are called.
        let mut known: HashMap<String, Item> = HashMap::new();
        loop {
            let own = self.own_device();
            let looked = {
                let (server, own, mut items) = (server.clone(), own.clone(), std::mem::take(&mut known));
                runtime::run(async move {
                    let seen = plex_seen(&server, own.as_deref(), &mut items).await;
                    (seen, items)
                })
                .await
            };
            known = looked.1;
            match looked.0 {
                Ok((devices, mut sessions, queues)) => {
                    // The server goes on listing what played here for a
                    // while after it stopped.
                    if !self.inner.player.is_playing() {
                        sessions.retain(|session| session.device_id != own);
                    }
                    let (devices_changed, sessions_changed) = {
                        let mut state = self.inner.state.borrow_mut();
                        state.plex_state.queues = queues;
                        let changed = state.devices != devices;
                        state.devices = devices;
                        (changed, state.sessions != sessions)
                    };
                    if sessions_changed {
                        self.set_sessions(sessions);
                    } else if devices_changed {
                        self.changed();
                    }
                }
                Err(err) => log::debug!("Could not ask the server what plays: {err}"),
            }
            for _ in 0..LOOKS {
                glib::timeout_future(STEP).await;
                if std::mem::take(&mut self.inner.state.borrow_mut().plex_state.look) {
                    // The player needs a moment to do and tell.
                    glib::timeout_future(STEP * 2).await;
                    break;
                }
            }
        }
    }

    fn plex_queue_of(&self, session: &Session) -> Option<ItemId> {
        let state = self.inner.state.borrow();
        let queue = state.plex_state.queues.get(session.device_id.as_deref()?)?;
        Some(ItemId::new(queue))
    }

    // Controlling

    /// Hands the player `device` a command and tells when that fails.
    fn plex_send(&self, server: PlexServer, device: String, path: &'static str, params: Vec<(&'static str, String)>) {
        let link = self.clone();
        glib::spawn_future_local(async move {
            let sent = runtime::run(async move {
                let params: Vec<(&str, &str)> = params
                    .iter()
                    .map(|(name, value)| (*name, value.as_str()))
                    .collect();
                server.command_player(&device, path, &params).await
            })
            .await;
            match sent {
                Ok(true) => link.inner.state.borrow_mut().plex_state.look = true,
                Ok(false) => crate::notify::message(&gettext("The other device does not answer")),
                Err(err) => {
                    crate::notify::failure(&gettext("Could not reach the other player"), &err)
                }
            }
        });
    }

    pub(super) fn plex_control(&self, server: PlexServer, session: &Session, control: Control) {
        let Some(device) = session.device_id.clone() else {
            return;
        };
        let (path, mut params) = match control {
            Control::Play => ("playback/play", vec![]),
            Control::Pause => ("playback/pause", vec![]),
            Control::Next => ("playback/skipNext", vec![]),
            Control::Previous => ("playback/skipPrevious", vec![]),
            Control::Stop => ("playback/stop", vec![]),
            Control::Seek(position) => ("playback/seekTo", vec![("offset", position.to_string())]),
            Control::Volume(volume) => (
                "playback/setParameters",
                vec![("volume", volume.clamp(0, 100).to_string())],
            ),
            Control::Repeat(repeat) => (
                "playback/setParameters",
                vec![("repeat", repeat_number(repeat).to_string())],
            ),
            Control::SkipTo(entry) => (
                "playback/skipTo",
                vec![("playQueueItemID", entry.to_string())],
            ),
            Control::QueueChanged => match self.plex_queue_of(session) {
                Some(queue) => (
                    "playback/refreshPlayQueue",
                    vec![("playQueueID", queue.to_string())],
                ),
                None => return,
            },
        };
        params.push(("type", session.media_type.clone().unwrap_or_else(|| "video".into())));
        self.plex_send(server, device, path, params);
    }

    /// Has the player of `session` go to `item` of its queue.
    pub(super) fn plex_skip_to(&self, server: PlexServer, session: &Session, item: &Item) {
        let (Some(device), Some(entry)) = (session.device_id.clone(), item.play_queue_item_id)
        else {
            return;
        };
        let params = vec![
            ("key", item.key.clone()),
            ("playQueueItemID", entry.to_string()),
            ("type", session.media_type.clone().unwrap_or_else(|| "video".into())),
        ];
        self.plex_send(server, device, "playback/skipTo", params);
    }

    pub(super) fn plex_play_on(&self, server: PlexServer, device: &str, key: ItemId) {
        let device = device.to_owned();
        glib::spawn_future_local(async move {
            let sent = runtime::run(async move {
                let item = server.item(key).await?;
                let queue = plex_queue_for(&server, &item).await?;
                let Some(start) = queue
                    .selected_index()
                    .and_then(|index| queue.items.get(index))
                    .or(queue.items.first())
                else {
                    return Ok(false);
                };
                let id = queue.id.to_string();
                // A film that was partly watched goes on where it was.
                server
                    .play_on_player(&device, &id, &start.key, kind_of(start), start.view_offset)
                    .await
            })
            .await;
            Self::tell_sent(sent, &gettext("Plays on the other device"));
        });
    }

    pub(super) fn plex_move_to(&self, server: PlexServer, device: &str) {
        let player = self.inner.player.clone();
        let (Some((queue, _)), Some(item)) = (player.server_queue(), player.loaded_item()) else {
            return;
        };
        let position = player
            .exact_position()
            .map_or(player.position(), |position| position.max(0.0) as u64);
        player.pause();
        let device = device.to_owned();
        glib::spawn_future_local(async move {
            let sent = runtime::run(async move {
                let queue = queue.to_string();
                server
                    .play_on_player(&device, &queue, &item.key, kind_of(&item), position)
                    .await
            })
            .await;
            if let Ok(true) = sent {
                player.stop();
            }
            Self::tell_sent(sent, &gettext("Goes on at the other device"));
        });
    }

    /// Goes on here with what the player of `session` plays, and has that
    /// one stop.
    pub(super) fn plex_fetch(&self, server: PlexServer, session: &Session) {
        let (Some(device), Some(media)) = (session.device_id.clone(), session.media_id.clone())
        else {
            return;
        };
        let progress = session.progress;
        let player = self.inner.player.clone();
        let link = self.clone();
        glib::spawn_future_local(async move {
            let fetched = runtime::run(async move {
                // Where it is by now, rather than where it last was seen.
                let timeline = server.player_timeline(&device).await.ok().flatten();
                let queue = match timeline.as_ref().and_then(|timeline| timeline.queue.as_deref()) {
                    Some(queue) => server.refresh_play_queue(ItemId::new(queue)).await?,
                    None => {
                        let item = server.item(ItemId::new(&media)).await?;
                        plex_queue_for(&server, &item).await?
                    }
                };
                let stopped = server
                    .command_player(&device, "playback/stop", &[("type", "video")])
                    .await;
                if let Err(err) = stopped {
                    log::debug!("Could not stop the other player: {err}");
                }
                Ok::<_, girens_model::Error>((queue, timeline))
            })
            .await;
            match fetched {
                Ok((queue, timeline)) => {
                    let entry = timeline
                        .as_ref()
                        .and_then(|timeline| timeline.entry.as_deref())
                        .map(ItemId::new);
                    let position = timeline.map_or(progress, |timeline| timeline.time);
                    player.play_queue(queue, entry, StartMode::At(position), false);
                    link.inner.state.borrow_mut().plex_state.look = true;
                }
                Err(err) => crate::notify::failure(
                    &gettext("Could not take over what played elsewhere"),
                    &err,
                ),
            }
        });
    }

    /// The play queue of `session`, when its player told which it is.
    pub(super) async fn plex_queue(
        &self,
        server: PlexServer,
        session: &Session,
    ) -> Option<girens_model::Result<PlayQueue>> {
        let queue = self.plex_queue_of(session)?;
        Some(runtime::run(async move { server.refresh_play_queue(queue).await }).await)
    }

    /// Adds the item with this rating key to the play queue of `session`.
    pub(super) async fn plex_add(
        &self,
        server: PlexServer,
        session: &Session,
        key: ItemId,
    ) -> girens_model::Result<()> {
        let (Some(queue), Some(device)) = (self.plex_queue_of(session), session.device_id.clone())
        else {
            return Err(girens_model::Error::NotFound(key));
        };
        let kind = session.media_type.clone().unwrap_or_else(|| "video".into());
        runtime::run(async move {
            let item = server.item(key).await?;
            server.add_to_play_queue(queue, &item, false).await?;
            let queue = queue.to_string();
            server
                .command_player(
                    &device,
                    "playback/refreshPlayQueue",
                    &[("playQueueID", &queue), ("type", &kind)],
                )
                .await
                .map(drop)
        })
        .await
    }

    /// Whether the queue of `session` is known, so that it can be shown
    /// and added to.
    pub(super) fn plex_knows_queue(&self, session: &Session) -> bool {
        self.plex_queue_of(session).is_some()
    }
}

/// A queue that plays `item`: a track within its album, so that the rest
/// of it follows.
async fn plex_queue_for(server: &PlexServer, item: &Item) -> girens_model::Result<PlayQueue> {
    match (item.kind, item.parent_rating_key) {
        (ItemKind::Track, Some(album)) => {
            let album = server.item(album).await?;
            server.create_play_queue(&album, Some(item), false).await
        }
        _ => server.create_play_queue(item, None, false).await,
    }
}

type Seen = (Vec<Device>, Vec<Session>, HashMap<String, String>);

/// Asks the server for its players and what plays on them. `items` keeps
/// what is known of the items the players name.
async fn plex_seen(
    server: &PlexServer,
    own: Option<&str>,
    items: &mut HashMap<String, Item>,
) -> girens_model::Result<Seen> {
    let clients = server.clients().await?;
    let playing = server.playing().await.unwrap_or_else(|err| {
        log::debug!("Could not ask who plays what: {err}");
        Vec::new()
    });
    let devices: Vec<Device> = clients
        .iter()
        .filter(|client| Some(client.id.as_str()) != own)
        .map(|client| Device {
            id: client.id.clone(),
            name: client.name.clone(),
            platform: client.product.clone().unwrap_or_default(),
            online: true,
            last_seen_at: None,
        })
        .collect();

    // What the players that can be controlled say themselves is newer
    // and tells more than what the server lists.
    let mut timelines = HashMap::new();
    for device in &devices {
        match server.player_timeline(&device.id).await {
            Ok(Some(timeline)) => {
                timelines.insert(device.id.clone(), timeline);
            }
            Ok(None) => {}
            Err(err) => log::debug!("Could not ask {} what it plays: {err}", device.name),
        }
    }
    let queues = timelines
        .iter()
        .filter_map(|(device, timeline)| Some((device.clone(), timeline.queue.clone()?)))
        .collect();

    let controllable = |player: &str| devices.iter().any(|device| device.id == player);
    let session = |player: &str, shown: Shown, timeline: Option<&Timeline>| Session {
        queue: session_name(player),
        entry: timeline.and_then(|timeline| timeline.entry.clone()),
        user_id: String::new(),
        user_name: None,
        media_type: None,
        media_id: None,
        title: shown.title,
        duration: shown.duration,
        media_file_id: None,
        artwork: shown.artwork,
        progress: timeline.map_or(0, |timeline| timeline.time),
        play_state: PlayState::Playing,
        controllable: controllable(player),
        follower_count: 0,
        device_id: Some(player.to_owned()),
        device_name: None,
        anchor_position_ms: None,
        anchor_server_time_ms: None,
        repeat_mode: timeline
            .and_then(|timeline| timeline.repeat)
            .map(repeat_of),
        volume: timeline.and_then(|timeline| timeline.volume),
        activity: Activity::Playback,
    };

    let mut sessions = Vec::new();
    for playing in &playing {
        let player = playing.player.id.as_str();
        // A player says the item it plays now; the server may still
        // list the one before.
        let timeline = timelines
            .get(player)
            .filter(|timeline| timeline.rating_key == playing.rating_key);
        let mut session = session(player, Shown::of_playing(playing), timeline);
        let paused = match timeline {
            Some(timeline) => timeline.paused,
            None => playing.player.state.as_deref() == Some("paused"),
        };
        if paused {
            session.play_state = PlayState::Paused;
        }
        if timeline.is_none() {
            session.progress = playing.view_offset;
        }
        session.media_type = Some(if playing.kind == "track" { "music" } else { "video" }.into());
        session.media_id = Some(playing.rating_key.clone());
        session.device_name = playing.player.title.clone();
        if let Some(user) = &playing.user {
            session.user_id = user.id.clone().unwrap_or_default();
            session.user_name = user.title.clone();
        }
        sessions.push(session);
    }
    // What plays on a player that the server does not list: for anyone
    // but its owner, that is everything.
    for (player, timeline) in &timelines {
        if sessions
            .iter()
            .any(|session| session.device_id.as_deref() == Some(player) && session.media_id.as_deref() == Some(&timeline.rating_key))
        {
            continue;
        }
        sessions.retain(|session| session.device_id.as_deref() != Some(player));
        if !items.contains_key(&timeline.rating_key) {
            match server.item(ItemId::new(&timeline.rating_key)).await {
                Ok(item) => {
                    items.insert(timeline.rating_key.clone(), item);
                }
                Err(err) => log::debug!("Could not ask what a player plays: {err}"),
            }
        }
        let shown = match items.get(&timeline.rating_key) {
            Some(item) => Shown::of_item(item),
            None => Shown {
                title: None,
                artwork: None,
                duration: Some(timeline.duration),
            },
        };
        let mut session = session(player, shown, Some(timeline));
        if timeline.paused {
            session.play_state = PlayState::Paused;
        }
        session.media_type = Some(timeline.kind.clone());
        session.media_id = Some(timeline.rating_key.clone());
        session.device_name = devices
            .iter()
            .find(|device| device.id == *player)
            .map(|device| device.name.clone());
        sessions.push(session);
    }
    sessions.sort_by(|a, b| a.queue.cmp(&b.queue));
    if items.len() > 50 {
        items.clear();
    }
    Ok((devices, sessions, queues))
}
