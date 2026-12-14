//! What ties the player here to the other players of a server.
//!
//! This is written around how Ister does it; `plex` has what a Plex
//! server does differently, and what it cannot do (playing along, and
//! choosing who may see and control what plays) is only there for Ister.
//!
//! While an Ister server is in use, Girens is one of the devices of the
//! user: it says that it is there, does what the server tells it, and
//! hears what plays elsewhere. What plays here can be controlled from
//! another device; what plays elsewhere can be controlled from here, be
//! fetched, or be played along with, in step with the player that leads.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use girens_ister::live::Update;
use girens_ister::remote::{
    follow_sync, Activity, Command, CommandKind, Control, Device, DeviceCommand, DeviceCommandKind,
    Followed, PlayState, Session, Sync,
};
use girens_ister::IsterServer;
use girens_model::ItemId;
use gtk::glib;

use crate::backend::Feature;
use crate::i18n::gettext;
use crate::player::{Event, Player, StartMode, Transport};
use crate::runtime;

mod plex;

/// Seconds between the times this device says that it is there, and that
/// it still plays along.
const PRESENCE_INTERVAL: u32 = 20;
/// Time between the steps that keep a player that plays along in step.
const SYNC_INTERVAL: Duration = Duration::from_millis(500);
/// A command of the server that is older than this, in seconds, came too
/// late to still be meant.
const COMMAND_AGE: i64 = 30;
/// After a jump to get in step, the player is left alone this long.
const SEEK_REST: Duration = Duration::from_secs(2);
/// Without a shared clock, a player that plays along jumps when it is
/// further off than this, in milliseconds.
const COARSE_STEP: f64 = 3000.0;
/// The most a jump aims ahead of where the leader is, in milliseconds.
const LONGEST_LEAD: f64 = 5000.0;

thread_local! {
    static CURRENT: RefCell<Option<Link>> = const { RefCell::new(None) };
}

/// Playing along with a session.
struct Following {
    queue: ItemId,
    /// The session as the server last told it.
    leader: Option<Session>,
    /// Says that this device still plays along, and keeps it in step.
    tasks: Vec<glib::JoinHandle<()>>,
    /// Until when the player is left alone after a jump.
    resting: Option<Instant>,
    /// How far ahead of the leader a jump aims, in milliseconds: as long
    /// as a jump was found to take.
    lead: f64,
}

#[derive(Default)]
struct State {
    server: Option<IsterServer>,
    /// The Plex server this is tied to instead, and what is kept for it.
    plex: Option<girens_plex::PlexServer>,
    plex_state: plex::PlexState,
    sessions: Vec<Session>,
    devices: Vec<Device>,
    /// What keeps this device known and hears what the server tells.
    tasks: Vec<glib::JoinHandle<()>>,
    /// What does what the server tells this device; started once the
    /// server knows the device, as it tells nothing to one it does not.
    hearing: Option<glib::JoinHandle<()>>,
    /// The queue whose commands are listened to, and what does that.
    commands: Option<(ItemId, glib::JoinHandle<()>)>,
    /// The queue this player leads: when it ends, the others hear so.
    leading: Option<ItemId>,
    /// Set when what plays ends without the others having to hear it:
    /// they know, or it goes on elsewhere.
    quiet: bool,
    following: Option<Following>,
}

struct Inner {
    player: Player,
    state: RefCell<State>,
    listeners: RefCell<Vec<(u64, Rc<dyn Fn()>)>>,
    next_listener: std::cell::Cell<u64>,
}

#[derive(Clone)]
pub struct Link {
    inner: Rc<Inner>,
}

fn abort(tasks: impl IntoIterator<Item = glib::JoinHandle<()>>) {
    for task in tasks {
        task.abort();
    }
}

/// Whether a command with this time on it is too old to do.
fn stale(timestamp: Option<&str>) -> bool {
    timestamp
        .and_then(|timestamp| glib::DateTime::from_iso8601(timestamp, None).ok())
        .zip(glib::DateTime::now_utc().ok())
        .is_some_and(|(sent, now)| now.difference(&sent).as_seconds() > COMMAND_AGE)
}

impl Link {
    /// Makes the link for `player`; it does nothing until [`Link::attach`].
    pub fn start(player: &Player) -> Self {
        let link = Self {
            inner: Rc::new(Inner {
                player: player.clone(),
                state: RefCell::default(),
                listeners: RefCell::default(),
                next_listener: std::cell::Cell::new(0),
            }),
        };
        let weak = Rc::downgrade(&link.inner);
        player.connect(move |event| {
            if let Some(inner) = weak.upgrade() {
                Link { inner }.on_player_event(event);
            }
        });
        let weak = Rc::downgrade(&link.inner);
        player.set_forward(move |transport| match weak.upgrade() {
            Some(inner) => Link { inner }.forward(transport),
            None => false,
        });
        CURRENT.set(Some(link.clone()));
        link
    }

    pub fn current() -> Option<Self> {
        CURRENT.with_borrow(Clone::clone)
    }

    /// Whether a server with devices is in use.
    pub fn tied() -> bool {
        Self::current().is_some_and(|link| link.server().is_some() || link.plex().is_some())
    }

    /// Calls `listener` when the sessions, the devices or what is played
    /// along with change.
    /// What it gives is for [`Link::disconnect`].
    pub fn connect_changed(&self, listener: impl Fn() + 'static) -> u64 {
        let id = self.inner.next_listener.get();
        self.inner.next_listener.set(id + 1);
        self.inner
            .listeners
            .borrow_mut()
            .push((id, Rc::new(listener)));
        id
    }

    /// No longer calls the listener that was given this id.
    pub fn disconnect(&self, id: u64) {
        self.inner
            .listeners
            .borrow_mut()
            .retain(|(known, _)| *known != id);
    }

    fn changed(&self) {
        let listeners: Vec<_> = self.inner.listeners.borrow().clone();
        for (_, listener) in listeners {
            listener();
        }
    }

    // What there is

    /// The server this is tied to.
    pub fn server(&self) -> Option<IsterServer> {
        self.inner.state.borrow().server.clone()
    }

    /// Everything that plays and that the user may see.
    pub fn sessions(&self) -> Vec<Session> {
        self.inner.state.borrow().sessions.clone()
    }

    /// The players of the user, this one among them.
    pub fn devices(&self) -> Vec<Device> {
        self.inner.state.borrow().devices.clone()
    }

    /// What the server knows this player by.
    pub fn own_device(&self) -> Option<String> {
        if self.plex().is_some() {
            let session = crate::session::Session::current();
            return Some(session.client_identifier().to_owned());
        }
        self.server()
            .and_then(|server| server.device_id().map(str::to_owned))
    }

    // What the server in use can do

    /// The server this is tied to, of either kind.
    pub fn backend(&self) -> Option<crate::backend::Server> {
        match (self.server(), self.plex()) {
            (Some(server), _) => Some(server.into()),
            (None, Some(server)) => Some(server.into()),
            (None, None) => None,
        }
    }

    /// Whether sessions can be played along with, and their owner chooses
    /// who may see and control them.
    pub fn shares(&self) -> bool {
        self.server().is_some()
    }

    /// Whether `session` is of the user here, on whichever device.
    pub fn is_own_user(&self, session: &Session) -> bool {
        self.server()
            .is_some_and(|server| server.user().id == session.user_id)
    }

    /// Whether what `session` plays can go on here instead.
    pub fn can_fetch(&self, session: &Session) -> bool {
        if self.plex().is_some() {
            return session.controllable;
        }
        self.is_own_user(session) && session.device_id.is_some()
    }

    /// Whether the entries of a play queue elsewhere can be taken out.
    pub fn edits_queues(&self) -> bool {
        self.server().is_some()
    }

    /// Whether the play queue of `session` can be shown and added to.
    pub fn knows_queue(&self, session: &Session) -> bool {
        match self.plex() {
            Some(_) => self.plex_knows_queue(session),
            None => true,
        }
    }

    /// The entry of its play queue that `session` plays, as the items of
    /// [`Link::queue_of`] name it.
    pub fn entry_of(&self, session: &Session) -> Option<ItemId> {
        match self.plex() {
            Some(_) => session.entry.as_deref().map(ItemId::new),
            None => session.entry_id(),
        }
    }

    /// The play queue of `session`; `None` when it is not known.
    pub async fn queue_of(
        &self,
        session: &Session,
    ) -> Option<girens_model::Result<girens_model::PlayQueue>> {
        if let Some(server) = self.plex() {
            return self.plex_queue(server, session).await;
        }
        let server = self.server()?;
        let queue = session.queue_id();
        Some(runtime::run(async move { server.refresh_play_queue(queue).await }).await)
    }

    /// Adds the item with this rating key to the play queue of `session`.
    pub async fn add_to_queue(&self, session: &Session, key: ItemId) -> girens_model::Result<()> {
        if let Some(server) = self.plex() {
            return self.plex_add(server, session, key).await;
        }
        let Some(server) = self.server() else {
            return Ok(());
        };
        let queue = session.queue_id();
        runtime::run(async move {
            let item = server.item(key).await?;
            server.add_to_play_queue(queue, &item, None).await?;
            // The player itself has to hear that its queue changed.
            server.send_command(queue, &Control::QueueChanged).await?;
            Ok(())
        })
        .await
    }

    /// Has the player of `session` go to `item` of its play queue.
    pub fn skip_to(&self, session: &Session, item: &girens_model::model::Item) {
        if let Some(server) = self.plex() {
            self.plex_skip_to(server, session, item);
        } else if let Some(entry) = item.play_queue_item_id {
            self.control(session, Control::SkipTo(entry));
        }
    }

    /// Whether `session` is what plays here.
    pub fn is_own(&self, session: &Session) -> bool {
        session.device_id.is_some() && session.device_id == self.own_device()
    }

    /// Whether something plays here that this player leads, so that it
    /// can go on elsewhere.
    pub fn leads(&self) -> bool {
        self.inner.player.server_queue().is_some() && !self.inner.player.is_following()
    }

    /// The queue that is played along with.
    pub fn following(&self) -> Option<ItemId> {
        let state = self.inner.state.borrow();
        state.following.as_ref().map(|following| following.queue)
    }

    /// The session that is played along with, as last told.
    pub fn leader(&self) -> Option<Session> {
        let state = self.inner.state.borrow();
        state.following.as_ref()?.leader.clone()
    }

    /// Whether there is anything to show: something plays, or another
    /// player of the user is there.
    pub fn has_company(&self) -> bool {
        let own = self.own_device();
        let state = self.inner.state.borrow();
        !state.sessions.is_empty()
            || state
                .devices
                .iter()
                .any(|device| device.online && Some(&device.id) != own.as_ref())
    }

    // Tying and untying

    /// Ties the link to the server in use, when that is one with devices.
    /// Does nothing when it is tied to that server already.
    pub fn attach(&self) {
        let backend = crate::session::Session::current()
            .server()
            .filter(|server| server.supports(Feature::Remote));
        let server = backend
            .as_ref()
            .and_then(|server| server.as_ister().cloned());
        let plex = backend.as_ref().and_then(|server| server.as_plex().cloned());
        let same = {
            let state = self.inner.state.borrow();
            // The connection itself: one that was made again has its own
            // tokens, and the old one is not to be used any more.
            let ister = match (&state.server, &server) {
                (Some(tied), Some(server)) => tied.is(server),
                (None, None) => true,
                _ => false,
            };
            ister
                && match (&state.plex, &plex) {
                    (Some(tied), Some(plex)) => tied.is(plex),
                    (None, None) => true,
                    _ => false,
                }
        };
        if same {
            return;
        }
        self.detach();
        if let Some(plex) = plex {
            let tasks = self.plex_tasks(&plex);
            {
                let mut state = self.inner.state.borrow_mut();
                state.plex = Some(plex);
                state.tasks = tasks;
            }
            self.changed();
            return;
        }
        let Some(server) = server else {
            return;
        };
        let tasks = vec![
            glib::spawn_future_local(self.clone().keep_present(server.clone())),
            glib::spawn_future_local(self.clone().hear_sessions(server.clone())),
        ];
        {
            let mut state = self.inner.state.borrow_mut();
            state.server = Some(server);
            state.tasks = tasks;
        }
        self.watch_queue();
        self.changed();
    }

    /// Unties the link: the server is no longer in use.
    pub fn detach(&self) {
        let old = self.inner.state.take();
        if old.server.is_none() && old.plex.is_none() {
            return;
        }
        abort(old.tasks);
        abort(old.hearing);
        abort(old.commands.map(|(_, task)| task));
        if let Some(following) = old.following {
            // Nothing keeps it in step any more.
            abort(following.tasks);
            self.inner.player.stop();
        }
        self.changed();
    }

    /// For when Girens closes: whoever plays along with what plays here
    /// hears that it is over, or the player that was played along with
    /// that this device left. Waits a moment at most.
    pub async fn farewell(&self) {
        let (server, leading, following) = {
            let mut state = self.inner.state.borrow_mut();
            (
                state.server.clone(),
                state.leading.take(),
                state.following.take(),
            )
        };
        let Some(server) = server else {
            return;
        };
        let following = following.map(|following| {
            abort(following.tasks);
            following.queue
        });
        if leading.is_none() && following.is_none() {
            return;
        }
        runtime::run(async move {
            let told = async {
                if let Some(queue) = leading {
                    let _ = server.send_command(queue, &Control::Stop).await;
                }
                if let Some(queue) = following {
                    let _ = server.follow(queue, false).await;
                }
            };
            let _ = tokio::time::timeout(Duration::from_secs(2), told).await;
        })
        .await;
    }

    /// Says every so often that this device is there, and keeps the list
    /// of devices and the clock of the server up to date.
    async fn keep_present(self, server: IsterServer) {
        let mut registered = false;
        loop {
            let known = {
                let server = server.clone();
                let name = glib::host_name().to_string();
                runtime::run(async move {
                    let known = if registered {
                        server.ping_device().await
                    } else {
                        server.register_device(&name).await.map(|_| true)
                    };
                    server.sync_clock().await;
                    (known, server.devices().await)
                })
                .await
            };
            match known {
                // A server that forgot this device hears of it again.
                (Ok(known), devices) => {
                    if known && !registered {
                        let hearing =
                            glib::spawn_future_local(self.clone().hear_device(server.clone()));
                        let old = self.inner.state.borrow_mut().hearing.replace(hearing);
                        abort(old);
                    }
                    registered = known;
                    if let Ok(devices) = devices {
                        let changed = {
                            let mut state = self.inner.state.borrow_mut();
                            let changed = state.devices != devices;
                            state.devices = devices;
                            changed
                        };
                        if changed {
                            self.changed();
                        }
                    }
                }
                (Err(err), _) => log::debug!("Could not tell the server of this device: {err}"),
            }
            glib::timeout_future_seconds(PRESENCE_INTERVAL).await;
        }
    }

    /// Does what the server tells this device.
    async fn hear_device(self, server: IsterServer) {
        let subscription = {
            let server = server.clone();
            runtime::run(async move { server.watch_device() }).await
        };
        let mut subscription = match subscription {
            Ok(subscription) => subscription,
            Err(err) => {
                log::warn!("Could not listen for commands: {err}");
                return;
            }
        };
        while let Some(update) = subscription.next().await {
            if let Update::Item(command) = update {
                self.on_device_command(command);
            }
        }
        log::warn!("The server no longer sends commands to this device");
    }

    /// Keeps the list of what plays.
    async fn hear_sessions(self, server: IsterServer) {
        let mut subscription = {
            let server = server.clone();
            runtime::run(async move { server.watch_sessions().await }).await
        };
        while let Some(update) = subscription.next().await {
            let sessions = match update {
                // The server tells of changes only: after a gap the
                // list as it is now has to be asked for.
                Update::Resumed => {
                    let server = server.clone();
                    match runtime::run(async move { server.sessions().await }).await {
                        Ok(sessions) => sessions,
                        Err(err) => {
                            log::debug!("Could not ask what plays: {err}");
                            continue;
                        }
                    }
                }
                Update::Item(sessions) => sessions,
            };
            self.set_sessions(sessions);
        }
    }

    fn set_sessions(&self, sessions: Vec<Session>) {
        let leader = {
            let mut state = self.inner.state.borrow_mut();
            state.sessions = sessions;
            let queue = state.following.as_ref().map(|following| following.queue);
            queue.map(|queue| {
                state
                    .sessions
                    .iter()
                    .find(|session| {
                        session.queue_id() == queue && session.activity == Activity::Playback
                    })
                    .cloned()
            })
        };
        if let Some(leader) = leader {
            self.on_leader(leader);
        }
        self.changed();
    }

    // What plays here

    fn on_player_event(&self, event: &Event) {
        self.plex_player_event(event);
        match event {
            Event::Started { .. } => {
                self.inner.state.borrow_mut().quiet = false;
                self.watch_queue();
            }
            Event::QueueChanged => self.watch_queue(),
            Event::Stopped => {
                let (leading, quiet, server) = {
                    let mut state = self.inner.state.borrow_mut();
                    abort(state.commands.take().map(|(_, task)| task));
                    (
                        state.leading.take(),
                        std::mem::take(&mut state.quiet),
                        state.server.clone(),
                    )
                };
                // Whoever plays along or controls this hears that it is
                // over, rather than see it fall silent.
                if let (Some(queue), false, Some(server)) = (leading, quiet, server) {
                    glib::spawn_future_local(async move {
                        let sent =
                            runtime::run(
                                async move { server.send_command(queue, &Control::Stop).await },
                            )
                            .await;
                        if let Err(err) = sent {
                            log::debug!("Could not tell that playback ended: {err}");
                        }
                    });
                }
            }
            Event::Following(false) => self.end_following(true),
            _ => {}
        }
    }

    /// Listens for the commands of the queue that plays, whether this
    /// player leads it or plays along with it.
    fn watch_queue(&self) {
        let playing = self.inner.player.server_queue().map(|(queue, _)| queue);
        let following = self.inner.player.is_following();
        let (server, left) = {
            let mut state = self.inner.state.borrow_mut();
            let Some(server) = state.server.clone() else {
                return;
            };
            let leading = playing.filter(|_| !following);
            let left = std::mem::replace(&mut state.leading, leading).filter(|left| {
                Some(*left) != leading && !std::mem::take(&mut state.quiet)
            });
            if state.commands.as_ref().map(|(queue, _)| *queue) == playing && left.is_none() {
                return;
            }
            if state.commands.as_ref().map(|(queue, _)| *queue) != playing {
                abort(state.commands.take().map(|(_, task)| task));
            }
            (server, left)
        };
        // Something else plays now: whoever played along with what
        // played before hears that it is over.
        if let Some(left) = left {
            let server = server.clone();
            glib::spawn_future_local(async move {
                let sent =
                    runtime::run(async move { server.send_command(left, &Control::Stop).await })
                        .await;
                if let Err(err) = sent {
                    log::debug!("Could not tell that playback ended: {err}");
                }
            });
        }
        if self.inner.state.borrow().commands.is_some() {
            return;
        }
        let Some(queue) = playing else {
            return;
        };
        let link = self.clone();
        let task = glib::spawn_future_local(async move {
            let mut subscription =
                runtime::run(async move { server.watch_commands(queue).await }).await;
            while let Some(update) = subscription.next().await {
                if let Update::Item(command) = update {
                    link.on_command(queue, command);
                }
            }
        });
        self.inner.state.borrow_mut().commands = Some((queue, task));
    }

    /// Where the item that plays starts in its file, in milliseconds: the
    /// server counts from the start of the file.
    fn file_offset(&self) -> f64 {
        self.inner
            .player
            .loaded_item()
            .map_or(0.0, |item| item.start_offset as f64)
    }

    fn on_command(&self, queue: ItemId, command: Command) {
        let player = &self.inner.player;
        if player.server_queue().map(|(playing, _)| playing) != Some(queue) {
            return;
        }
        let following = player.is_following();
        match command.kind {
            CommandKind::Play => player.apply(Transport::Play),
            CommandKind::Pause => player.apply(Transport::Pause),
            CommandKind::Next => player.apply(Transport::Next),
            CommandKind::Previous => player.apply(Transport::Previous),
            CommandKind::Seek => {
                if let Some(position) = command.position {
                    let position = (position as f64 - self.file_offset()).max(0.0);
                    self.rest_after_seek();
                    player.apply(Transport::Seek(position as u64));
                }
            }
            CommandKind::SkipToItem => {
                let entry = command
                    .entry
                    .map(|entry| ItemId::new(&format!("{queue}:{entry}")));
                let index = player
                    .queue_items()
                    .iter()
                    .position(|item| entry.is_some() && item.play_queue_item_id == entry);
                if let Some(index) = index {
                    player.apply(Transport::Index(index));
                }
            }
            CommandKind::QueueChanged => player.reload_queue(),
            // How loud it is and what repeats is up to the player that
            // leads; the others only hear of it.
            CommandKind::SetRepeat if !following => {
                if let Some(mode) = command.repeat_mode {
                    player.set_repeat_mode(mode);
                    player.report();
                }
            }
            CommandKind::SetVolume if !following => {
                if let Some(volume) = command.volume {
                    player.set_volume(volume);
                    player.report();
                }
            }
            CommandKind::Stop => {
                if following {
                    crate::notify::message(&gettext("What you played along with has stopped"));
                    self.end_following(false);
                }
                // Everyone heard this already.
                self.inner.state.borrow_mut().quiet = true;
                player.stop();
            }
            CommandKind::StopFollow
                if following && command.target_device_id == self.own_device() =>
            {
                crate::notify::message(&gettext("You were taken out of the session"));
                self.end_following(false);
                player.stop();
            }
            _ => {}
        }
    }

    /// Asks the player that leads for what a button here asks.
    fn forward(&self, transport: Transport) -> bool {
        let (Some(queue), Some(server)) = (self.following(), self.server()) else {
            return false;
        };
        let control = match transport {
            Transport::Play => Control::Play,
            Transport::Pause => Control::Pause,
            Transport::Next => Control::Next,
            Transport::Previous => Control::Previous,
            Transport::Seek(position) => Control::Seek(position + self.file_offset() as u64),
            Transport::Index(index) => {
                let entry = self
                    .inner
                    .player
                    .queue_items()
                    .get(index)
                    .and_then(|item| item.play_queue_item_id);
                match entry {
                    Some(entry) => Control::SkipTo(entry),
                    None => return true,
                }
            }
        };
        self.send(server, queue, control);
        true
    }

    fn send(&self, server: IsterServer, queue: ItemId, control: Control) {
        glib::spawn_future_local(async move {
            let sent =
                runtime::run(async move { server.send_command(queue, &control).await }).await;
            match sent {
                Ok(true) => {}
                Ok(false) => crate::notify::message(&gettext("You may not control this session")),
                Err(err) => {
                    crate::notify::failure(&gettext("Could not reach the other player"), &err)
                }
            }
        });
    }

    /// Tells whoever plays `session` what to do.
    pub fn control(&self, session: &Session, control: Control) {
        if let Some(server) = self.plex() {
            self.plex_control(server, session, control);
        } else if let Some(server) = self.server() {
            self.send(server, session.queue_id(), control);
        }
    }

    // What the server tells this device

    fn on_device_command(&self, command: DeviceCommand) {
        if stale(command.timestamp.as_deref()) {
            log::warn!("A command of the server came too late to do");
            return;
        }
        let Some(server) = self.server() else {
            return;
        };
        let player = self.inner.player.clone();
        let queue = command.queue.as_deref().map(ItemId::new);
        match command.kind {
            DeviceCommandKind::PlayMedia => {
                let (Some(media_type), Some(media)) = (command.media_type, command.media_id)
                else {
                    return;
                };
                let start = command.start_id;
                glib::spawn_future_local(async move {
                    let queue = runtime::run(async move {
                        server
                            .play_queue_for(&media_type, &media, start.as_deref())
                            .await
                    })
                    .await;
                    match queue {
                        Ok(queue) => player.play_queue(queue, None, StartMode::Resume, false),
                        Err(err) => crate::notify::failure(
                            &gettext("Could not play what another device asked for"),
                            &err,
                        ),
                    }
                });
            }
            DeviceCommandKind::TakeoverQueue => {
                let Some(queue) = queue else {
                    return;
                };
                let position = command.position.unwrap_or(0.0).max(0.0);
                glib::spawn_future_local(async move {
                    let fetched =
                        runtime::run(async move { server.refresh_play_queue(queue).await }).await;
                    match fetched {
                        Ok(queue) => {
                            // The position counts from the start of the file.
                            let offset = queue
                                .selected_index()
                                .and_then(|index| queue.items.get(index))
                                .map_or(0.0, |item| item.start_offset as f64);
                            let position = (position - offset).max(0.0) as u64;
                            player.play_queue(queue, None, StartMode::At(position), false);
                        }
                        Err(err) => crate::notify::failure(
                            &gettext("Could not take over what played elsewhere"),
                            &err,
                        ),
                    }
                });
            }
            DeviceCommandKind::StartFollow => {
                if let Some(queue) = queue {
                    self.follow(queue);
                }
            }
            DeviceCommandKind::HandoffQueue => {
                let (Some(queue), Some(target)) = (queue, command.target_device_id) else {
                    return;
                };
                // Only the queue that plays here, as its leader, can leave.
                let leads = player.server_queue().map(|(playing, _)| playing) == Some(queue)
                    && !player.is_following();
                if leads && Some(&target) != self.own_device().as_ref() {
                    self.move_to(&target);
                }
            }
            DeviceCommandKind::Other => {}
        }
    }

    // Other devices

    /// Starts the item with this rating key on another player of the user.
    pub fn play_on(&self, device: &str, key: ItemId) {
        if let Some(server) = self.plex() {
            self.plex_play_on(server, device, key);
            return;
        }
        let Some(server) = self.server() else {
            return;
        };
        let device = device.to_owned();
        glib::spawn_future_local(async move {
            let sent = runtime::run(async move {
                let item = server.item(key).await?;
                // A track plays within its album, so that the rest follows.
                match (item.kind, item.parent_rating_key) {
                    (girens_model::model::ItemKind::Track, Some(album)) => {
                        let album = server.item(album).await?;
                        server.play_on(&device, &album, Some(&item)).await
                    }
                    _ => server.play_on(&device, &item, None).await,
                }
            })
            .await;
            Self::tell_sent(sent, &gettext("Plays on the other device"));
        });
    }

    fn tell_sent(sent: girens_model::Result<bool>, done: &str) {
        match sent {
            Ok(true) => crate::notify::message(done),
            Ok(false) => crate::notify::message(&gettext("The other device does not answer")),
            Err(err) => crate::notify::failure(&gettext("Could not reach the other device"), &err),
        }
    }

    /// Has another player of the user go on with what plays here.
    pub fn move_to(&self, device: &str) {
        if let Some(server) = self.plex() {
            self.plex_move_to(server, device);
            return;
        }
        let player = self.inner.player.clone();
        let (Some(server), Some((queue, _))) = (self.server(), player.server_queue()) else {
            return;
        };
        if player.is_following() {
            return;
        }
        let position = player
            .exact_position()
            .unwrap_or(player.position() as f64)
            + self.file_offset();
        // Pausing tells the server where playback is.
        player.pause();
        let device = device.to_owned();
        let link = self.clone();
        glib::spawn_future_local(async move {
            let sent = runtime::run(async move {
                server.take_over_on(&device, queue, position as u64).await
            })
            .await;
            if let Ok(true) = sent {
                // It goes on elsewhere: nobody is to hear that it ended.
                link.inner.state.borrow_mut().quiet = true;
                player.stop();
            }
            Self::tell_sent(sent, &gettext("Goes on at the other device"));
        });
    }

    /// Asks the player of `session`, one of the user's own, to hand what
    /// it plays to this one.
    pub fn fetch(&self, session: &Session) {
        if let Some(server) = self.plex() {
            self.plex_fetch(server, session);
            return;
        }
        let (Some(server), Some(device)) = (self.server(), session.device_id.clone()) else {
            return;
        };
        let queue = session.queue_id();
        glib::spawn_future_local(async move {
            let sent =
                runtime::run(async move { server.fetch_from(&device, queue).await }).await;
            match sent {
                Ok(true) => {}
                other => Self::tell_sent(other, ""),
            }
        });
    }

    // Playing along

    /// Plays along with the session of this queue.
    pub fn follow(&self, queue: ItemId) {
        let Some(server) = self.server() else {
            return;
        };
        let link = self.clone();
        glib::spawn_future_local(async move {
            let started = {
                let server = server.clone();
                runtime::run(async move {
                    match server.follow(queue, true).await? {
                        Followed::Ok => {}
                        other => return Ok(Err(other)),
                    }
                    let sessions = server.sessions().await?;
                    let fetched = server.refresh_play_queue(queue).await?;
                    Ok(Ok((sessions, fetched)))
                })
                .await
            };
            let (sessions, fetched) = match started {
                Ok(Ok(started)) => started,
                Ok(Err(Followed::NoLibraryAccess)) => {
                    crate::notify::message(&gettext(
                        "You have no access to the library this plays from",
                    ));
                    return;
                }
                Ok(Err(_)) => {
                    crate::notify::message(&gettext("This session cannot be played along with"));
                    return;
                }
                Err(err) => {
                    let text = gettext("Could not play along");
                    let err: girens_model::Error = err;
                    crate::notify::failure(&text, &err);
                    return;
                }
            };
            let leader = sessions
                .iter()
                .find(|session| session.queue_id() == queue)
                .cloned();
            let player = link.inner.player.clone();
            // The same file as the leader, so that both count alike.
            if let Some((item, file)) = leader.as_ref().and_then(|leader| {
                Some((server.session_item(leader)?, leader.media_file_id.as_deref()?))
            }) {
                player.prefer_file(item, ItemId::new(file));
            }
            let entry = leader.as_ref().and_then(Session::entry_id);
            let offset = fetched
                .items
                .iter()
                .find(|item| entry.is_some() && item.play_queue_item_id == entry)
                .map_or(0, |item| item.start_offset);
            let position = leader
                .as_ref()
                .map_or(0, |leader| leader.progress.saturating_sub(offset));
            // The player says that playing along ended when something
            // else was playing along before; that is over by now.
            player.play_queue(fetched, entry, StartMode::At(position), true);
            if let Some(leader) = &leader {
                let whose = crate::util::detail_line([
                    leader.user_name.clone(),
                    leader.device_name.clone(),
                ]);
                crate::notify::message(&crate::i18n::gettext_f(
                    "Playing along with {}",
                    &[&whose],
                ));
            }
            let tasks = vec![
                glib::spawn_future_local(link.clone().keep_following(server, queue)),
                glib::spawn_future_local(link.clone().keep_in_step()),
            ];
            let old = link.inner.state.borrow_mut().following.replace(Following {
                queue,
                leader,
                tasks,
                resting: Some(Instant::now() + SEEK_REST),
                lead: 100.0,
            });
            abort(old.into_iter().flat_map(|old| old.tasks));
            link.watch_queue();
            link.sessions_changed();
        });
    }

    fn sessions_changed(&self) {
        let sessions = self.sessions();
        self.set_sessions(sessions);
    }

    /// Stops playing along, and playback with it.
    pub fn stop_following(&self) {
        if self.following().is_some() {
            self.inner.player.stop();
        }
    }

    /// Forgets what is played along with; with `tell`, the server hears
    /// that this device left.
    fn end_following(&self, tell: bool) {
        let Some(following) = self.inner.state.borrow_mut().following.take() else {
            return;
        };
        abort(following.tasks);
        self.inner.player.steer(1.0);
        if let (true, Some(server)) = (tell, self.server()) {
            let queue = following.queue;
            glib::spawn_future_local(async move {
                let left = runtime::run(async move { server.follow(queue, false).await }).await;
                if let Err(err) = left {
                    log::debug!("Could not tell that playing along ended: {err}");
                }
            });
        }
        self.changed();
    }

    /// Says every so often that this device still plays along.
    async fn keep_following(self, server: IsterServer, queue: ItemId) {
        loop {
            glib::timeout_future_seconds(PRESENCE_INTERVAL).await;
            let server = server.clone();
            let still = runtime::run(async move { server.follow(queue, true).await }).await;
            if let Ok(Followed::NotFound | Followed::NoLibraryAccess) = still {
                crate::notify::message(&gettext("What you played along with has stopped"));
                // Not from within this task, which ending it would cut off.
                let link = self.clone();
                glib::idle_add_local_once(move || {
                    link.end_following(false);
                    link.inner.state.borrow_mut().quiet = true;
                    link.inner.player.stop();
                });
                return;
            }
        }
    }

    /// Leaves the player alone for a while, after a jump.
    fn rest_after_seek(&self) {
        if let Some(following) = self.inner.state.borrow_mut().following.as_mut() {
            following.resting = Some(Instant::now() + SEEK_REST);
        }
    }

    /// The session that is played along with changed, or is gone.
    fn on_leader(&self, leader: Option<Session>) {
        let player = &self.inner.player;
        let Some(leader) = leader else {
            // The list is whole: a session that is not in it has ended.
            crate::notify::message(&gettext("What you played along with has stopped"));
            self.end_following(false);
            self.inner.state.borrow_mut().quiet = true;
            player.stop();
            return;
        };
        if let Some(following) = self.inner.state.borrow_mut().following.as_mut() {
            following.leader = Some(leader.clone());
        }
        // Until the player has something loaded there is nothing to steer.
        let Some(position) = player.exact_position() else {
            return;
        };
        let entry = leader.entry_id();
        let playing = player.server_queue().and_then(|(_, entry)| entry);
        if entry.is_some() && entry != playing {
            let index = player
                .queue_items()
                .iter()
                .position(|item| item.play_queue_item_id == entry);
            match index {
                Some(index) => player.apply(Transport::Index(index)),
                // The queue grew since it was fetched.
                None => player.reload_queue(),
            }
            return;
        }
        match (leader.play_state, player.is_paused()) {
            (PlayState::Playing, true) => player.apply(Transport::Play),
            (PlayState::Paused, false) => player.apply(Transport::Pause),
            _ => {}
        }
        // Without a clock to share, the reports of the leader are all
        // there is to go by; small differences are left alone.
        let shared = leader.anchor_position_ms.is_some() && leader.anchor_server_time_ms.is_some();
        let resting = self.resting();
        if !shared && !resting {
            let target = leader.progress as f64 - self.file_offset();
            if (position - target).abs() > COARSE_STEP {
                self.rest_after_seek();
                player.apply(Transport::Seek(target.max(0.0) as u64));
            }
        }
    }

    fn resting(&self) -> bool {
        let state = self.inner.state.borrow();
        state
            .following
            .as_ref()
            .and_then(|following| following.resting)
            .is_some_and(|until| Instant::now() < until)
    }

    /// Keeps this player in step with the one it plays along with.
    async fn keep_in_step(self) {
        loop {
            glib::timeout_future(SYNC_INTERVAL).await;
            self.step();
        }
    }

    /// One step: works out where the leader is by now from what it last
    /// told and the clock of the server, and jumps or changes the speed
    /// to be there too.
    fn step(&self) {
        let player = &self.inner.player;
        let (leader, rested, lead) = {
            let mut state = self.inner.state.borrow_mut();
            let Some(following) = state.following.as_mut() else {
                return;
            };
            if following.resting.is_some_and(|until| Instant::now() < until) {
                return;
            }
            (
                following.leader.clone(),
                following.resting.take().is_some(),
                following.lead,
            )
        };
        let (Some(leader), Some(server)) = (leader, self.server()) else {
            return;
        };
        let anchor = leader
            .anchor_position_ms
            .zip(leader.anchor_server_time_ms)
            .filter(|_| leader.play_state == PlayState::Playing);
        let same = leader.entry_id() == player.server_queue().and_then(|(_, entry)| entry);
        let (Some((anchor_position, anchor_time)), true, false) =
            (anchor, same, player.is_paused())
        else {
            player.steer(1.0);
            return;
        };
        let Some(now) = server.server_time(Duration::ZERO) else {
            return;
        };
        let Some(position) = player.exact_position() else {
            return;
        };
        let target = anchor_position as f64 + (now - anchor_time) - self.file_offset();
        let error = position - target;
        if rested {
            // How far off the last jump landed is how much longer, or
            // shorter, a jump takes than was reckoned with.
            if let Some(following) = self.inner.state.borrow_mut().following.as_mut() {
                following.lead = (lead - error).clamp(0.0, LONGEST_LEAD);
            }
        }
        let steer = player.steering();
        match follow_sync(error, steer) {
            Sync::Seek => {
                player.steer(1.0);
                self.rest_after_seek();
                player.apply(Transport::Seek((target + lead).max(0.0) as u64));
            }
            Sync::Speed(speed) => player.steer(speed),
            Sync::Keep => {}
        }
        #[cfg(debug_assertions)]
        if std::env::var_os("GIRENS_DEBUG_FOLLOW").is_some() {
            eprintln!("follow: {error:+.0} ms off, speed {:.4}", player.steering());
        }
    }

    /// Does what a step of `GIRENS_DEBUG_REMOTE` asks: `sessions` and
    /// `devices` print them; `send <play|pause|next|previous|stop>`,
    /// `send seek <ms>` and `send volume <n>` control the first session
    /// that does not play here; `follow` plays along with it, `unfollow`
    /// stops that, `fetch` has it go on here; `move` has the first other
    /// device go on with what plays here and `playon <key>` starts an item
    /// there; `state` prints what plays here.
    #[cfg(debug_assertions)]
    pub fn debug(&self, command: &str) {
        let mut words = command.split_whitespace();
        let (verb, first, second) = (words.next(), words.next(), words.next());
        // One that plays before one that lingers after it was stopped.
        let mut others: Vec<_> = self
            .sessions()
            .into_iter()
            .filter(|session| !self.is_own(session))
            .collect();
        others.sort_by_key(|session| session.play_state != PlayState::Playing);
        let other = others.into_iter().next();
        let own = self.own_device();
        let device = self
            .devices()
            .into_iter()
            .find(|device| device.online && Some(&device.id) != own.as_ref());
        let number = second.and_then(|word| word.parse::<u64>().ok());
        match (verb, first) {
            (Some("sessions"), _) => {
                for session in self.sessions() {
                    eprintln!(
                        "session: {:?} on {:?} by {:?}, {:?} at {} ms, volume {:?}, repeat {:?}, \
                         {} following, controllable {}, own {}",
                        session.title,
                        session.device_name,
                        session.user_name,
                        session.play_state,
                        session.progress,
                        session.volume,
                        session.repeat_mode,
                        session.follower_count,
                        session.controllable,
                        self.is_own(&session),
                    );
                }
                eprintln!("sessions: {}", self.sessions().len());
            }
            (Some("devices"), _) => {
                for device in self.devices() {
                    eprintln!(
                        "device: {} ({}), online {}, own {}",
                        device.name,
                        device.platform,
                        device.online,
                        Some(&device.id) == own.as_ref()
                    );
                }
            }
            (Some("state"), _) => {
                let player = &self.inner.player;
                eprintln!(
                    "state: {:?}, paused {}, at {:?} ms, following {:?}, steering {}, volume {}, \
                     repeat {:?}",
                    player.current_item().map(|item| item.title),
                    player.is_paused(),
                    player.exact_position().map(|position| position.round()),
                    self.following().is_some(),
                    player.steering(),
                    player.volume(),
                    player.repeat_mode(),
                );
            }
            (Some("send"), Some(what)) => {
                let control = match (what, number) {
                    ("play", _) => Control::Play,
                    ("pause", _) => Control::Pause,
                    ("next", _) => Control::Next,
                    ("previous", _) => Control::Previous,
                    ("stop", _) => Control::Stop,
                    ("seek", Some(position)) => Control::Seek(position),
                    ("volume", Some(volume)) => Control::Volume(volume as i32),
                    ("repeat", _) => Control::Repeat(girens_ister::remote::Repeat::All),
                    _ => return,
                };
                match other {
                    Some(session) => self.control(&session, control),
                    None => eprintln!("send: nothing plays elsewhere"),
                }
            }
            (Some("follow"), _) => match other {
                Some(session) => self.follow(session.queue_id()),
                None => eprintln!("follow: nothing plays elsewhere"),
            },
            (Some("unfollow"), _) => self.stop_following(),
            (Some("fetch"), _) => match other {
                Some(session) => self.fetch(&session),
                None => eprintln!("fetch: nothing plays elsewhere"),
            },
            (Some("move"), _) => match device {
                Some(device) => self.move_to(&device.id),
                None => eprintln!("move: no other device is there"),
            },
            (Some("playon"), Some(key)) => match device {
                Some(device) => self.play_on(&device.id, ItemId::new(key)),
                None => eprintln!("playon: no other device is there"),
            },
            _ => {}
        }
    }
}
