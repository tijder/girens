//! Devices, what plays where, and playing along.
//!
//! A player registers itself as a device and says every so often that it
//! is there; the server then sends it commands. What plays anywhere is
//! told as a list of sessions, which can be controlled or played along
//! with when their owner allows it.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use girens_model::model::Item;
use girens_model::{Error, ItemId, PlayQueue, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::live::{Channel, Subscription, Tokens};
use crate::map::{self, Kind};
use crate::server::IsterServer;
use crate::{queries, wire};

/// How many times the clock of the server is asked for one measurement.
const CLOCK_PROBES: usize = 8;
/// After this long the clock is measured again.
const CLOCK_AGE: Duration = Duration::from_secs(120);
const CLOCK_PROBE_TIME: Duration = Duration::from_secs(2);

/// What a server keeps for this module.
#[derive(Default)]
pub(crate) struct State {
    channel: OnceLock<Channel>,
    clock: Mutex<Option<Clock>>,
    clock_busy: tokio::sync::Mutex<()>,
    /// Whether the server knows of the volume of a player.
    volume: tokio::sync::OnceCell<bool>,
}

#[derive(Clone, Copy)]
struct Clock {
    /// What to add to the time here to get the time of the server, in
    /// milliseconds.
    offset: f64,
    measured: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlayState {
    Playing,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Repeat {
    #[default]
    None,
    All,
    One,
}

impl Repeat {
    fn name(self) -> &'static str {
        match self {
            Repeat::None => "NONE",
            Repeat::All => "ALL",
            Repeat::One => "ONE",
        }
    }
}

/// What a session is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Activity {
    Playback,
    Reading,
    Game,
    #[serde(other)]
    Other,
}

/// Something that plays, on any device of anyone who lets it be seen.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    #[serde(rename = "playQueueId")]
    pub queue: String,
    /// The entry of the queue that plays.
    #[serde(rename = "playQueueItemId")]
    pub entry: Option<String>,
    pub user_id: String,
    pub user_name: Option<String>,
    pub media_type: Option<String>,
    pub media_id: Option<String>,
    pub title: Option<String>,
    #[serde(rename = "durationInMilliseconds")]
    pub duration: Option<u64>,
    /// The file the player opened; one that plays along opens the same.
    pub media_file_id: Option<String>,
    #[serde(rename = "artworkImageId")]
    pub artwork: Option<String>,
    #[serde(rename = "progressInMilliseconds")]
    pub progress: u64,
    pub play_state: PlayState,
    /// Whether whoever asks may control it.
    pub controllable: bool,
    #[serde(default)]
    pub follower_count: u32,
    pub device_id: Option<String>,
    pub device_name: Option<String>,
    /// The position at the moment `anchor_server_time_ms`, on the clock
    /// of the server.
    pub anchor_position_ms: Option<i64>,
    pub anchor_server_time_ms: Option<f64>,
    pub repeat_mode: Option<Repeat>,
    #[serde(default)]
    pub volume: Option<i32>,
    #[serde(rename = "activityKind")]
    pub activity: Activity,
}

impl Session {
    /// The id the queue goes by in Girens.
    pub fn queue_id(&self) -> ItemId {
        ItemId::new(&self.queue)
    }

    /// The id the playing entry goes by in a queue of Girens.
    pub fn entry_id(&self) -> Option<ItemId> {
        self.entry
            .as_deref()
            .map(|entry| ItemId::new(&format!("{}:{entry}", self.queue)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CommandKind {
    Play,
    Pause,
    Next,
    Previous,
    Seek,
    SkipToItem,
    QueueChanged,
    StopFollow,
    SetRepeat,
    SetVolume,
    Stop,
    #[serde(other)]
    Other,
}

/// What a remote control tells whoever plays a queue.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Command {
    #[serde(rename = "command")]
    pub kind: CommandKind,
    #[serde(rename = "positionInMilliseconds")]
    pub position: Option<u64>,
    /// The entry to skip to.
    #[serde(rename = "playQueueItemId")]
    pub entry: Option<String>,
    /// The device that has to stop playing along.
    pub target_device_id: Option<String>,
    pub repeat_mode: Option<Repeat>,
    #[serde(default)]
    pub volume: Option<i32>,
}

/// A command to send to whoever plays a queue.
#[derive(Debug, Clone, PartialEq)]
pub enum Control {
    Play,
    Pause,
    Next,
    Previous,
    Seek(u64),
    /// To the entry of the queue with this id, as [`Item::play_queue_item_id`]
    /// gives it.
    SkipTo(ItemId),
    QueueChanged,
    Repeat(Repeat),
    Volume(i32),
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DeviceCommandKind {
    PlayMedia,
    TakeoverQueue,
    StartFollow,
    HandoffQueue,
    #[serde(other)]
    Other,
}

/// What the server tells this device to do.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceCommand {
    #[serde(rename = "command")]
    pub kind: DeviceCommandKind,
    pub media_type: Option<String>,
    pub media_id: Option<String>,
    pub start_id: Option<String>,
    #[serde(rename = "playQueueId")]
    pub queue: Option<String>,
    #[serde(rename = "positionInMilliseconds")]
    pub position: Option<f64>,
    pub target_device_id: Option<String>,
    pub timestamp: Option<String>,
}

/// A player of the user that registered itself.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    #[serde(rename = "deviceId")]
    pub id: String,
    pub name: String,
    pub platform: String,
    pub online: bool,
    pub last_seen_at: Option<String>,
}

/// A device that plays along with a session.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Follower {
    pub user_id: String,
    pub user_name: Option<String>,
    pub device_id: String,
    pub device_name: Option<String>,
}

/// Who may see or control what a user plays.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sharing {
    /// `EVERYONE`, `ALLOWLIST` or `PRIVATE`.
    pub now_playing_scope: String,
    /// `PRIVATE`, `EVERYONE`, `ALLOWLIST` or `SAME_AS_NOW_PLAYING`.
    pub control_scope: String,
    #[serde(default)]
    pub now_playing_allowed_user_ids: Vec<String>,
    #[serde(default)]
    pub control_allowed_user_ids: Vec<String>,
}

/// Someone a user can allow to see or control what plays.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ShareableUser {
    pub id: String,
    pub name: Option<String>,
}

/// What the player tells with every report, for remote controls and for
/// who plays along.
#[derive(Debug, Clone, Copy, Default)]
pub struct Report {
    /// 0 to 100.
    pub volume: Option<i32>,
    pub repeat: Option<Repeat>,
    /// When the reported position was read.
    pub sampled: Option<Instant>,
}

/// How asking to play along ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Followed {
    Ok,
    /// There is no such session, or it may not be played along with.
    NotFound,
    /// The user may not see the library it plays from.
    NoLibraryAccess,
}

/// What a player that plays along does to get in step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sync {
    /// Nothing: it is in step, or near enough not to change what works.
    Keep,
    /// Jump to where the leader is.
    Seek,
    /// Play at this speed, 1.0 being the normal one.
    Speed(f64),
}

/// Further off than this, in milliseconds, only a jump helps.
const SEEK_ABOVE: f64 = 250.0;
/// Further off than this the speed is changed.
const STEER_ABOVE: f64 = 40.0;
/// This close the speed goes back to normal.
const IN_STEP_BELOW: f64 = 15.0;
/// The most the speed is changed by, which cannot be heard.
const LARGEST_STEER: f64 = 0.02;
/// The error at which the speed is changed the most.
const FULL_STEER_AT: f64 = 200.0;

/// How to get in step when this player is `error` milliseconds ahead of
/// the leader (behind when negative) while playing at `speed`. The same
/// rule as the Ister player has: between being in step and being off
/// enough to steer nothing changes, so that the speed does not flutter.
pub fn follow_sync(error: f64, speed: f64) -> Sync {
    let off = error.abs();
    if off > SEEK_ABOVE {
        Sync::Seek
    } else if off > STEER_ABOVE {
        let change = LARGEST_STEER * (off / FULL_STEER_AT).min(1.0);
        let speed = if error > 0.0 { 1.0 - change } else { 1.0 + change };
        Sync::Speed((speed * 10_000.0).round() / 10_000.0)
    } else if off <= IN_STEP_BELOW && speed != 1.0 {
        Sync::Speed(1.0)
    } else {
        Sync::Keep
    }
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64() * 1000.0)
}

/// The offset of a clock from measurements `(offset, round trip)`, both in
/// milliseconds: the median of those that were not slow, as a slow answer
/// took an unknown part of its time on the way back.
fn clock_offset(samples: &[(f64, f64)]) -> Option<f64> {
    if samples.len() < 3 {
        return None;
    }
    let fastest = samples.iter().map(|sample| sample.1).fold(f64::MAX, f64::min);
    let mut offsets: Vec<f64> = samples
        .iter()
        .filter(|sample| sample.1 <= 2.0 * fastest)
        .map(|sample| sample.0)
        .collect();
    offsets.sort_by(f64::total_cmp);
    let middle = offsets.len() / 2;
    Some(if offsets.len() % 2 == 1 {
        offsets[middle]
    } else {
        (offsets[middle - 1] + offsets[middle]) / 2.0
    })
}

/// The entry of a queue as the server names it, from the id it has in a
/// queue of Girens (`<queue>:<entry>`).
fn entry_of(id: ItemId) -> &'static str {
    id.as_str().split_once(':').map_or(id.as_str(), |(_, entry)| entry)
}

impl IsterServer {
    fn channel(&self) -> &Channel {
        self.remote().channel.get_or_init(|| {
            let weak = self.weak();
            let tokens: Tokens = std::sync::Arc::new(move |rejected: Option<String>| {
                let server = weak.upgrade();
                Box::pin(async move {
                    match server {
                        Some(server) => server.access_token(rejected.as_deref()).await,
                        None => Err(Error::Server("the server is no longer in use".into())),
                    }
                })
            });
            Channel::new(self.api_url(), tokens)
        })
    }

    fn own_device(&self) -> Result<&str> {
        self.device_id()
            .ok_or_else(|| Error::Server("this player has no name for the server".into()))
    }

    /// Whether the server tells and sets how loud a player is, which it
    /// does from 6.3 on. An older one refuses whatever names the volume.
    pub async fn knows_volume(&self) -> bool {
        let known = self
            .remote()
            .volume
            .get_or_try_init(|| async {
                match self.query::<Value>(queries::KNOWS_VOLUME, json!({})).await {
                    Ok(_) => Ok(true),
                    Err(Error::Server(message)) if message.contains("volume") => Ok(false),
                    // Not known yet; asked again next time.
                    Err(err) => Err(err),
                }
            })
            .await;
        known.is_ok_and(|known| *known)
    }

    // The clock

    /// Measures how far the clock of the server is from the one here, when
    /// that was not done lately. Whether the difference is known afterwards.
    pub async fn sync_clock(&self) -> bool {
        let fresh = |server: &Self| {
            server
                .remote()
                .clock
                .lock()
                .ok()
                .and_then(|clock| *clock)
                .is_some_and(|clock| clock.measured.elapsed() < CLOCK_AGE)
        };
        if fresh(self) {
            return true;
        }
        let _one_at_a_time = self.remote().clock_busy.lock().await;
        if fresh(self) {
            return true;
        }
        let url = format!("{}/time", self.api_url().trim_end_matches('/'));
        let mut samples = Vec::new();
        for _ in 0..CLOCK_PROBES {
            let sent = now_ms();
            let started = Instant::now();
            let answer = async {
                let response = self.http().get(&url).timeout(CLOCK_PROBE_TIME).send().await?;
                response.error_for_status()?.json::<Value>().await
            }
            .await;
            let round_trip = started.elapsed().as_secs_f64() * 1000.0;
            if let Some(server_time) = answer.ok().and_then(|answer| answer["serverTimeMs"].as_f64()) {
                samples.push((server_time - round_trip / 2.0 - sent, round_trip));
            }
        }
        let mut clock = self.remote().clock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match clock_offset(&samples) {
            Some(offset) => {
                log::debug!("The clock of the server is {offset:.1} ms ahead");
                *clock = Some(Clock {
                    offset,
                    measured: Instant::now(),
                });
                true
            }
            // An old measurement is better than none: clocks drift slowly.
            None => clock.is_some(),
        }
    }

    /// The time on the clock of the server, in milliseconds, `ago` before
    /// now. `None` when the clock was never measured.
    pub fn server_time(&self, ago: Duration) -> Option<f64> {
        let clock = (*self.remote().clock.lock().ok()?)?;
        Some(now_ms() + clock.offset - ago.as_secs_f64() * 1000.0)
    }

    // Devices

    /// Makes this player known to the server. `name` is for the first
    /// time: a player the server knows keeps the name it has there.
    pub async fn register_device(&self, name: &str) -> Result<Device> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Answer {
            register_device: Device,
        }
        let variables = json!({ "device": self.own_device()?, "name": name });
        let answer: Answer = self.query(queries::REGISTER_DEVICE, variables).await?;
        Ok(answer.register_device)
    }

    /// Says that this player is there. `false` when the server does not
    /// know it, and it has to register again.
    pub async fn ping_device(&self) -> Result<bool> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Answer {
            ping_device: bool,
        }
        let variables = json!({ "device": self.own_device()? });
        let answer: Answer = self.query(queries::PING_DEVICE, variables).await?;
        Ok(answer.ping_device)
    }

    /// The players of the user, the one seen last first.
    pub async fn devices(&self) -> Result<Vec<Device>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Answer {
            my_devices: Vec<Device>,
        }
        let answer: Answer = self.query(queries::MY_DEVICES, json!({})).await?;
        Ok(answer.my_devices)
    }

    pub async fn rename_device(&self, device: &str, name: &str) -> Result<()> {
        let variables = json!({ "device": device, "name": name });
        let _: Value = self.query(queries::RENAME_DEVICE, variables).await?;
        Ok(())
    }

    pub async fn remove_device(&self, device: &str) -> Result<()> {
        let _: Value = self
            .query(queries::REMOVE_DEVICE, json!({ "device": device }))
            .await?;
        Ok(())
    }

    /// What the server tells this player to do, for as long as the result
    /// is kept.
    pub fn watch_device(&self) -> Result<Subscription<DeviceCommand>> {
        let variables = json!({ "device": self.own_device()? });
        Ok(self.channel().subscribe(queries::DEVICE_COMMANDS, variables))
    }

    async fn send_device_command(&self, mut variables: Value, command: &str) -> Result<bool> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Answer {
            send_device_command: bool,
        }
        variables["command"] = json!(command);
        let answer: Answer = self.query(queries::SEND_DEVICE_COMMAND, variables).await?;
        Ok(answer.send_device_command)
    }

    /// Starts `item` on another player of the user. `false` when that one
    /// is not there to hear it.
    pub async fn play_on(&self, device: &str, item: &Item, start: Option<&Item>) -> Result<bool> {
        let input = self.queue_input(item, start, false).await?;
        // The server wants the kind of what plays, not of what it is in.
        let media_type = match input["sourceType"].as_str() {
            Some("MOVIE") => "MOVIE",
            Some("SHOW") => "EPISODE",
            Some("ALBUM") => "TRACK",
            Some("BOOK") => "CHAPTER",
            Some("PODCAST") => "PODCAST_EPISODE",
            _ => return Err(Error::NotFound(item.rating_key)),
        };
        let variables = json!({
            "device": device,
            "type": media_type,
            "id": input["sourceId"],
            "start": input["startId"],
        });
        self.send_device_command(variables, "PLAY_MEDIA").await
    }

    /// Has another player of the user go on with a queue at `position`
    /// milliseconds; whoever played it stops.
    pub async fn take_over_on(&self, device: &str, queue: ItemId, position: u64) -> Result<bool> {
        let variables = json!({
            "device": device,
            "queue": queue.as_str(),
            "position": position as f64,
        });
        self.send_device_command(variables, "TAKEOVER_QUEUE").await
    }

    /// Has another player of the user play along with a queue.
    pub async fn follow_on(&self, device: &str, queue: ItemId) -> Result<bool> {
        let variables = json!({ "device": device, "queue": queue.as_str() });
        self.send_device_command(variables, "START_FOLLOW").await
    }

    /// Asks the player `device`, which plays `queue`, to hand it to this
    /// one.
    pub async fn fetch_from(&self, device: &str, queue: ItemId) -> Result<bool> {
        let variables = json!({
            "device": device,
            "queue": queue.as_str(),
            "target": self.own_device()?,
        });
        self.send_device_command(variables, "HANDOFF_QUEUE").await
    }

    /// The queue the server told this player to start: `media` is what it
    /// is made of, of the kind that `media_type` plays in.
    pub async fn play_queue_for(
        &self,
        media_type: &str,
        media: &str,
        start: Option<&str>,
    ) -> Result<PlayQueue> {
        let source = match media_type {
            "MOVIE" => "MOVIE",
            "EPISODE" => "SHOW",
            "TRACK" => "ALBUM",
            "CHAPTER" => "BOOK",
            "PODCAST_EPISODE" => "PODCAST",
            other => return Err(Error::Server(format!("cannot play a {other}"))),
        };
        let input = json!({
            "sourceType": source,
            "sourceId": media,
            "startId": start,
            "shuffle": false,
        });
        self.new_play_queue(input).await
    }

    // What plays

    /// Everything that plays and that the user may see.
    pub async fn sessions(&self) -> Result<Vec<Session>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Snapshot {
            now_playing: Vec<Session>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Answer {
            server_activity_snapshot: Snapshot,
        }
        let document = if self.knows_volume().await {
            queries::NOW_PLAYING
        } else {
            queries::NOW_PLAYING_PLAIN
        };
        let answer: Answer = self.query(document, json!({})).await?;
        Ok(answer.server_activity_snapshot.now_playing)
    }

    /// The list of [`sessions`](Self::sessions), again with every change.
    pub async fn watch_sessions(&self) -> Subscription<Vec<Session>> {
        let document = if self.knows_volume().await {
            queries::NOW_PLAYING_CHANGES
        } else {
            queries::NOW_PLAYING_CHANGES_PLAIN
        };
        self.channel().subscribe(document, json!({}))
    }

    /// The commands for whoever plays `queue`.
    pub async fn watch_commands(&self, queue: ItemId) -> Subscription<Command> {
        let document = if self.knows_volume().await {
            queries::PLAYBACK_COMMANDS
        } else {
            queries::PLAYBACK_COMMANDS_PLAIN
        };
        let variables = json!({ "queue": queue.as_str() });
        self.channel().subscribe(document, variables)
    }

    /// Tells whoever plays `queue` what to do. `false` when nothing plays
    /// it or the user may not control it.
    pub async fn send_command(&self, queue: ItemId, control: &Control) -> Result<bool> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Answer {
            send_playback_command: bool,
        }
        let knows_volume = self.knows_volume().await;
        let mut variables = json!({ "queue": queue.as_str() });
        let command = match control {
            Control::Play => "PLAY",
            Control::Pause => "PAUSE",
            Control::Next => "NEXT",
            Control::Previous => "PREVIOUS",
            Control::Seek(position) => {
                variables["position"] = json!((*position).min(i32::MAX as u64));
                "SEEK"
            }
            Control::SkipTo(entry) => {
                variables["item"] = json!(entry_of(*entry));
                "SKIP_TO_ITEM"
            }
            Control::QueueChanged => "QUEUE_CHANGED",
            Control::Repeat(repeat) => {
                variables["repeat"] = json!(repeat.name());
                "SET_REPEAT"
            }
            Control::Volume(_) if !knows_volume => return Ok(false),
            Control::Volume(volume) => {
                variables["volume"] = json!((*volume).clamp(0, 100));
                "SET_VOLUME"
            }
            Control::Stop => "STOP",
        };
        variables["command"] = json!(command);
        let document = if knows_volume {
            queries::SEND_PLAYBACK_COMMAND
        } else {
            queries::SEND_PLAYBACK_COMMAND_PLAIN
        };
        let answer: Answer = self.query(document, variables).await?;
        Ok(answer.send_playback_command)
    }

    /// Takes an entry out of a queue.
    pub async fn remove_from_play_queue(&self, queue: ItemId, entry: ItemId) -> Result<PlayQueue> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Answer {
            remove_play_queue_item: wire::PlayQueue,
        }
        let variables = json!({ "queue": queue.as_str(), "item": entry_of(entry) });
        let answer: Answer = self.query(queries::REMOVE_PLAY_QUEUE_ITEM, variables).await?;
        Ok(self.play_queue(&answer.remove_play_queue_item))
    }

    /// Where the picture of a session is.
    pub fn session_artwork(&self, session: &Session) -> Option<String> {
        let image = session.artwork.as_deref()?;
        Some(format!(
            "{}/images/{image}/download",
            self.api_url().trim_end_matches('/')
        ))
    }

    /// The item of Girens a session plays, when it is of a kind Girens
    /// shows.
    pub fn session_item(&self, session: &Session) -> Option<ItemId> {
        let kind = match session.media_type.as_deref()? {
            "MOVIE" => Kind::Movie,
            "EPISODE" => Kind::Episode,
            "TRACK" => Kind::Track,
            "CHAPTER" => Kind::Chapter,
            "PODCAST_EPISODE" => Kind::PodcastEpisode,
            _ => return None,
        };
        Some(map::id(kind, session.media_id.as_deref()?))
    }

    // Playing along

    /// Says that this player plays along with `queue`, or no longer does.
    /// While it does, this is to be said again every twenty seconds.
    pub async fn follow(&self, queue: ItemId, active: bool) -> Result<Followed> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Answer {
            follow_play_queue: String,
        }
        let variables = json!({
            "queue": queue.as_str(),
            "device": self.own_device()?,
            "active": active,
        });
        let answer: Answer = self.query(queries::FOLLOW_PLAY_QUEUE, variables).await?;
        Ok(match answer.follow_play_queue.as_str() {
            "OK" => Followed::Ok,
            "NO_LIBRARY_ACCESS" => Followed::NoLibraryAccess,
            _ => Followed::NotFound,
        })
    }

    /// The devices that play along with a session of the user.
    pub async fn followers(&self, queue: ItemId) -> Result<Vec<Follower>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Answer {
            session_followers: Vec<Follower>,
        }
        let variables = json!({ "queue": queue.as_str() });
        let answer: Answer = self.query(queries::SESSION_FOLLOWERS, variables).await?;
        Ok(answer.session_followers)
    }

    /// Sends a device away that plays along with a session of the user.
    pub async fn remove_follower(&self, queue: ItemId, follower: &Follower) -> Result<()> {
        let variables = json!({
            "queue": queue.as_str(),
            "user": follower.user_id,
            "device": follower.device_id,
        });
        let _: Value = self.query(queries::REMOVE_FOLLOWER, variables).await?;
        Ok(())
    }

    // Sharing

    /// Who may see and control what the user plays, and who can be chosen
    /// for that.
    pub async fn sharing(&self) -> Result<(Sharing, Vec<ShareableUser>)> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Answer {
            playback_sharing_settings: Sharing,
            shareable_users: Vec<ShareableUser>,
        }
        let answer: Answer = self.query(queries::SHARING, json!({})).await?;
        Ok((answer.playback_sharing_settings, answer.shareable_users))
    }

    pub async fn set_sharing(&self, sharing: &Sharing) -> Result<()> {
        let variables = json!({ "input": {
            "nowPlayingScope": sharing.now_playing_scope,
            "controlScope": sharing.control_scope,
            "nowPlayingAllowedUserIds": sharing.now_playing_allowed_user_ids,
            "controlAllowedUserIds": sharing.control_allowed_user_ids,
        }});
        let _: Value = self.query(queries::UPDATE_SHARING, variables).await?;
        Ok(())
    }

    /// Who may control one session of the user, whatever is set for the
    /// others; without a scope it follows those again.
    pub async fn set_session_sharing(
        &self,
        queue: ItemId,
        scope: Option<&str>,
        users: &[String],
    ) -> Result<()> {
        let variables = json!({ "queue": queue.as_str(), "scope": scope, "users": users });
        let _: Value = self.query(queries::SET_SESSION_SHARING, variables).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_answers_do_not_set_the_clock() {
        // Too few to tell.
        assert_eq!(clock_offset(&[(5.0, 10.0), (6.0, 10.0)]), None);
        // The slow one, far off, is left out.
        let samples = [(10.0, 4.0), (12.0, 5.0), (11.0, 4.0), (90.0, 300.0)];
        assert_eq!(clock_offset(&samples), Some(11.0));
        let samples = [(10.0, 4.0), (12.0, 5.0), (11.0, 4.0), (13.0, 6.0)];
        assert_eq!(clock_offset(&samples), Some(11.5));
    }

    #[test]
    fn a_follower_jumps_steers_or_leaves_it() {
        assert_eq!(follow_sync(900.0, 1.0), Sync::Seek);
        assert_eq!(follow_sync(-251.0, 1.0), Sync::Seek);
        // Ahead: slower, and the most at 200 ms and beyond.
        assert_eq!(follow_sync(100.0, 1.0), Sync::Speed(0.99));
        assert_eq!(follow_sync(240.0, 1.0), Sync::Speed(0.98));
        assert_eq!(follow_sync(-100.0, 1.0), Sync::Speed(1.01));
        // In between nothing changes, whatever the speed is.
        assert_eq!(follow_sync(30.0, 1.0), Sync::Keep);
        assert_eq!(follow_sync(30.0, 0.99), Sync::Keep);
        // In step: back to normal, once.
        assert_eq!(follow_sync(-10.0, 1.01), Sync::Speed(1.0));
        assert_eq!(follow_sync(10.0, 1.0), Sync::Keep);
    }

    #[test]
    fn an_entry_is_told_without_its_queue() {
        assert_eq!(entry_of(ItemId::new("queue:entry")), "entry");
        assert_eq!(entry_of(ItemId::new("entry")), "entry");
    }

    #[test]
    fn a_session_reads_what_the_server_tells() {
        let session: Session = serde_json::from_value(json!({
            "playQueueId": "q", "playQueueItemId": "e", "userId": "u", "userName": "Ann",
            "mediaType": "MOVIE", "mediaId": "m", "title": "A film",
            "durationInMilliseconds": 1000, "mediaFileId": "f", "artworkImageId": null,
            "progressInMilliseconds": 10, "playState": "PAUSED", "updatedAt": "now",
            "controllable": true, "followerCount": 2, "deviceId": null, "deviceName": null,
            "anchorPositionMs": 10, "anchorServerTimeMs": 1.7e12, "repeatMode": "ALL",
            "volume": 40, "activityKind": "SOMETHING_NEW"
        }))
        .unwrap();
        assert_eq!(session.play_state, PlayState::Paused);
        assert_eq!(session.repeat_mode, Some(Repeat::All));
        assert_eq!(session.activity, Activity::Other);
        assert_eq!(session.entry_id(), Some(ItemId::new("q:e")));
        let command: Command =
            serde_json::from_value(json!({ "command": "LATER_ADDED", "timestamp": "now" })).unwrap();
        assert_eq!(command.kind, CommandKind::Other);
    }
}
