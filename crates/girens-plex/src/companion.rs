//! Remote control, the way Plex calls Companion, through the server.
//!
//! A player that asks the server for commands is listed by it among its
//! clients; anyone signed in to the server can then tell it what to do,
//! by handing the server a command with the name of the player on it.
//! The player says what it plays in a timeline, which the server keeps
//! for whoever controls it. Nothing here needs the player and what
//! controls it to reach each other.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::time::Duration;

use reqwest::StatusCode;
use serde::Deserialize;

use crate::server::{Envelope, PlexServer};
use crate::{Error, Result};

/// What a player says of itself with all it asks the server.
const PLAYER: [(&str, &str); 3] = [
    ("deviceClass", "pc"),
    ("protocolVersion", "3"),
    (
        "protocolCapabilities",
        "timeline,playback,navigation,playqueues",
    ),
];
/// What a remote control may ask of this player.
const CONTROLLABLE: &str =
    "playPause,stop,volume,repeat,seekTo,skipPrevious,skipNext,stepBack,stepForward";
/// The server keeps a request for a command about twenty seconds.
const COMMAND_WAIT: Duration = Duration::from_secs(45);
/// How long a player gets to do what it is told.
const ANSWER_WAIT: Duration = Duration::from_secs(10);
const TARGET: &str = "x-plex-target-client-identifier";
/// Without a version of its platform, the server refuses a player that
/// asks for commands.
const PLATFORM_VERSION: (&str, &str) = ("x-plex-platform-version", env!("CARGO_PKG_VERSION"));

/// A player the server can pass commands to.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Client {
    #[serde(rename = "machineIdentifier")]
    pub id: String,
    pub name: String,
    pub product: Option<String>,
    #[serde(default)]
    pub protocol_capabilities: String,
}

/// Whoever plays something, as the server tells its owner.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Playing {
    pub rating_key: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub title: Option<String>,
    pub parent_title: Option<String>,
    pub grandparent_title: Option<String>,
    pub thumb: Option<String>,
    pub parent_thumb: Option<String>,
    pub grandparent_thumb: Option<String>,
    pub duration: Option<u64>,
    #[serde(default)]
    pub view_offset: u64,
    #[serde(rename = "User")]
    pub user: Option<PlayingUser>,
    #[serde(rename = "Player")]
    pub player: PlayingPlayer,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PlayingUser {
    pub id: Option<String>,
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayingPlayer {
    #[serde(rename = "machineIdentifier")]
    pub id: String,
    pub title: Option<String>,
    pub product: Option<String>,
    /// `playing`, `paused` or `buffering`.
    pub state: Option<String>,
}

#[derive(Deserialize)]
struct Clients {
    #[serde(default, rename = "Server")]
    clients: Vec<Client>,
}

#[derive(Deserialize)]
struct Sessions {
    #[serde(default, rename = "Metadata")]
    playing: Vec<Playing>,
}

/// What a remote control tells this player.
#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    /// What to do, such as `/player/playback/pause`.
    pub path: String,
    /// The number the answer has to carry.
    pub id: String,
    /// What sent it.
    pub controller: Option<String>,
    /// What came with it, such as `offset`.
    pub params: HashMap<String, String>,
}

impl Command {
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params.get(name).map(String::as_str)
    }

    /// A parameter that is a number.
    pub fn number<T: std::str::FromStr>(&self, name: &str) -> Option<T> {
        self.param(name)?.parse().ok()
    }
}

/// What a player plays, as it tells whoever controls it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Timeline {
    /// `music` or `video`.
    pub kind: String,
    pub paused: bool,
    /// Milliseconds.
    pub time: u64,
    pub duration: u64,
    pub rating_key: String,
    pub key: String,
    /// The play queue and the entry of it.
    pub queue: Option<String>,
    pub entry: Option<String>,
    /// 0 to 100.
    pub volume: Option<i32>,
    /// 0 for nothing, 1 for the one item, 2 for the whole queue.
    pub repeat: Option<u8>,
    pub shuffle: bool,
}

/// The attributes of every `name` element in `xml`. What the server sends
/// here is flat and small: elements with attributes, nothing more.
fn elements(xml: &str, name: &str) -> Vec<HashMap<String, String>> {
    let mut found = Vec::new();
    let open = format!("<{name}");
    let mut rest = xml;
    while let Some(start) = rest.find(&open) {
        rest = &rest[start + open.len()..];
        // `<Timeline` is not `<TimelineEntry`.
        if !rest.starts_with(|c: char| c.is_whitespace() || c == '/' || c == '>') {
            continue;
        }
        let mut attributes = HashMap::new();
        loop {
            rest = rest.trim_start();
            if rest.is_empty() || rest.starts_with('>') || rest.starts_with("/>") {
                break;
            }
            let Some((key, after)) = rest.split_once('=') else {
                break;
            };
            let after = after.trim_start();
            let Some(quote) = after.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
                break;
            };
            let Some((value, after)) = after[1..].split_once(quote) else {
                break;
            };
            attributes.insert(key.trim().to_owned(), unescape(value));
            rest = after;
        }
        found.push(attributes);
    }
    found
}

fn unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest.find(';').filter(|end| *end <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let known = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix("#x")
                .and_then(|code| u32::from_str_radix(code, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|code| code.parse().ok()))
                .and_then(char::from_u32),
        };
        match known {
            Some(known) => {
                out.push(known);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The command in what the server answers a player that asks for one.
fn parse_command(xml: &str) -> Option<Command> {
    let mut attributes = elements(xml, "Command").into_iter().next()?;
    let path = attributes.remove("path")?;
    let path = if path.starts_with('/') {
        path
    } else {
        format!("/{path}")
    };
    let id = attributes.remove("commandID").unwrap_or_default();
    let controller = attributes.remove("clientIdentifier");
    // What the remote control put in its request comes as `queryOffset`
    // for `offset`.
    let params = attributes
        .into_iter()
        .filter_map(|(name, value)| {
            let name = name.strip_prefix("query")?;
            let mut letters = name.chars();
            let first = letters.next()?.to_ascii_lowercase();
            Some((format!("{first}{}", letters.as_str()), value))
        })
        .collect();
    Some(Command {
        path,
        id,
        controller,
        params,
    })
}

/// What plays according to the timelines of a player: one for music, one
/// for video and one for photos, of which at most one is not stopped.
fn parse_timeline(xml: &str) -> Option<Timeline> {
    elements(xml, "Timeline")
        .into_iter()
        .filter(|timeline| {
            timeline
                .get("state")
                .is_some_and(|state| state != "stopped")
                && timeline.contains_key("ratingKey")
                && timeline.get("type").is_some_and(|kind| kind != "photo")
        })
        .map(|mut timeline| {
            let mut take = |name: &str| timeline.remove(name);
            Timeline {
                kind: take("type").unwrap_or_default(),
                paused: take("state").as_deref() == Some("paused"),
                time: take("time").and_then(|time| time.parse().ok()).unwrap_or(0),
                duration: take("duration")
                    .and_then(|duration| duration.parse().ok())
                    .unwrap_or(0),
                rating_key: take("ratingKey").unwrap_or_default(),
                key: take("key").unwrap_or_default(),
                queue: take("playQueueID").filter(|queue| !queue.is_empty()),
                entry: take("playQueueItemID").filter(|entry| !entry.is_empty()),
                volume: take("volume").and_then(|volume| volume.parse().ok()),
                repeat: take("repeat").and_then(|repeat| repeat.parse().ok()),
                shuffle: take("shuffle").as_deref() == Some("1"),
            }
        })
        .next()
}

/// The timelines a player sends: what plays, or nothing.
fn timeline_xml(server: &PlexServer, playing: Option<&Timeline>, command: u64) -> String {
    let base = server.base_url();
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<MediaContainer commandID=\"{command}\" location=\"{}\">",
        match playing {
            Some(playing) if playing.kind == "video" => "fullScreenVideo",
            _ => "navigation",
        }
    );
    for kind in ["music", "video", "photo"] {
        match playing.filter(|playing| playing.kind == kind) {
            Some(playing) => {
                let mut attributes = vec![
                    ("controllable", CONTROLLABLE.to_owned()),
                    ("type", kind.to_owned()),
                    ("itemType", kind.to_owned()),
                    (
                        "state",
                        if playing.paused { "paused" } else { "playing" }.to_owned(),
                    ),
                    ("time", playing.time.to_string()),
                    ("duration", playing.duration.to_string()),
                    ("seekRange", format!("0-{}", playing.duration)),
                    ("shuffle", u8::from(playing.shuffle).to_string()),
                    ("repeat", playing.repeat.unwrap_or(0).to_string()),
                    ("volume", playing.volume.unwrap_or(100).to_string()),
                    ("mute", "0".to_owned()),
                    ("protocol", base.scheme().to_owned()),
                    ("address", base.host_str().unwrap_or_default().to_owned()),
                    (
                        "port",
                        base.port_or_known_default().unwrap_or(32400).to_string(),
                    ),
                    ("machineIdentifier", server.machine_identifier().to_owned()),
                    (
                        "providerIdentifier",
                        "com.plexapp.plugins.library".to_owned(),
                    ),
                    ("ratingKey", playing.rating_key.clone()),
                    ("key", playing.key.clone()),
                ];
                if let Some(queue) = &playing.queue {
                    attributes.push(("containerKey", format!("/playQueues/{queue}")));
                    attributes.push(("playQueueID", queue.clone()));
                    if let Some(entry) = &playing.entry {
                        attributes.push(("playQueueItemID", entry.clone()));
                    }
                }
                xml.push_str("<Timeline");
                for (name, value) in attributes {
                    xml.push_str(&format!(" {name}=\"{}\"", escape(&value)));
                }
                xml.push_str("/>");
            }
            None => xml.push_str(&format!(
                "<Timeline controllable=\"{CONTROLLABLE}\" type=\"{kind}\" state=\"stopped\"/>"
            )),
        }
    }
    xml.push_str("</MediaContainer>");
    xml
}

impl PlexServer {
    fn next_command_id(&self) -> u64 {
        self.commands.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// The players the server can pass commands to, this one among them
    /// once it asks for commands.
    pub async fn clients(&self) -> Result<Vec<Client>> {
        let envelope: Envelope<Clients> = self.get("/clients", &[]).await?;
        Ok(envelope.container.clients)
    }

    /// What plays on the server. It only tells its owner; for anyone else
    /// this is empty.
    pub async fn playing(&self) -> Result<Vec<Playing>> {
        match self.get::<Envelope<Sessions>>("/status/sessions", &[]).await {
            Ok(envelope) => Ok(envelope.container.playing),
            Err(Error::Unauthorized) => Ok(Vec::new()),
            Err(Error::Status { status, .. })
                if status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND =>
            {
                Ok(Vec::new())
            }
            Err(err) => Err(err),
        }
    }

    /// Waits for a remote control to tell this player something; `None`
    /// when nothing came in the time the server waits. Asking is also
    /// what has the server list this player among its clients.
    pub async fn next_command(&self) -> Result<Option<Command>> {
        let mut params = vec![("timeout", "1")];
        params.extend(PLAYER);
        let response = self
            .http()
            .get(self.url("/player/proxy/poll", &params, false))
            // The server refuses to answer this in JSON.
            .header("accept", "*/*")
            .header(PLATFORM_VERSION.0, PLATFORM_VERSION.1)
            .timeout(COMMAND_WAIT)
            .send()
            .await?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED {
            return Err(Error::Unauthorized);
        }
        if !status.is_success() {
            return Err(Error::Status {
                status,
                url: "/player/proxy/poll".into(),
            });
        }
        Ok(parse_command(&response.text().await?))
    }

    /// Tells the remote control that its command was done.
    pub async fn answer_command(&self, command: &Command) -> Result<()> {
        let mut params = vec![("commandID", command.id.as_str())];
        params.extend(PLAYER);
        self.http()
            .post(self.url("/player/proxy/response", &params, false))
            .header("accept", "*/*")
            .header(PLATFORM_VERSION.0, PLATFORM_VERSION.1)
            .header("content-type", "text/xml;charset=utf-8")
            .body("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<Response code=\"200\" status=\"OK\"/>")
            .send()
            .await?;
        Ok(())
    }

    /// Says what this player plays, or that it plays nothing, to whoever
    /// controls it. `command` is the number of the last command it got.
    pub async fn tell_timeline(&self, playing: Option<&Timeline>, command: u64) -> Result<()> {
        let state = match playing {
            Some(playing) if playing.paused => "paused",
            Some(_) => "playing",
            None => "stopped",
        };
        let number = command.to_string();
        let mut params = vec![("state", state), ("commandID", number.as_str())];
        params.extend(PLAYER);
        self.http()
            .post(self.url("/player/proxy/timeline", &params, false))
            .header("accept", "*/*")
            .header(PLATFORM_VERSION.0, PLATFORM_VERSION.1)
            .header("content-type", "text/xml;charset=utf-8")
            .body(timeline_xml(self, playing, command))
            .send()
            .await?;
        Ok(())
    }

    /// Tells the player `player` to do `path` (such as `playback/pause`).
    /// False when the player did not answer or the server does not know
    /// it.
    pub async fn command_player(
        &self,
        player: &str,
        path: &str,
        params: &[(&str, &str)],
    ) -> Result<bool> {
        let number = self.next_command_id().to_string();
        let mut params = params.to_vec();
        params.push(("commandID", &number));
        let sent = self
            .http()
            .get(self.url(&format!("/player/{path}"), &params, false))
            .header("accept", "*/*")
            .header(PLATFORM_VERSION.0, PLATFORM_VERSION.1)
            .header(TARGET, player)
            .timeout(ANSWER_WAIT)
            .send()
            .await;
        match sent {
            Ok(response) if response.status() == StatusCode::UNAUTHORIZED => {
                Err(Error::Unauthorized)
            }
            Ok(response) => Ok(response.status().is_success()),
            Err(err) if err.is_timeout() => Ok(false),
            Err(err) => Err(err.into()),
        }
    }

    /// Starts the entry with the key `key` of the play queue `queue` on
    /// the player `player`, `offset` milliseconds in. `kind` is `video`
    /// or `music`.
    pub async fn play_on_player(
        &self,
        player: &str,
        queue: &str,
        key: &str,
        kind: &str,
        offset: u64,
    ) -> Result<bool> {
        let base = self.base_url();
        let container = format!("/playQueues/{queue}?window=100&own=1");
        let port = base.port_or_known_default().unwrap_or(32400).to_string();
        let offset = offset.to_string();
        let params = [
            ("providerIdentifier", "com.plexapp.plugins.library"),
            ("machineIdentifier", self.machine_identifier()),
            ("protocol", base.scheme()),
            ("address", base.host_str().unwrap_or_default()),
            ("port", port.as_str()),
            ("offset", offset.as_str()),
            ("key", key),
            ("type", kind),
            ("containerKey", container.as_str()),
        ];
        self.command_player(player, "playback/playMedia", &params)
            .await
    }

    /// What the player `player` plays, as it last told the server; `None`
    /// when it plays nothing or never told.
    pub async fn player_timeline(&self, player: &str) -> Result<Option<Timeline>> {
        let number = self.next_command_id().to_string();
        let response = self
            .http()
            .get(self.url(
                "/player/timeline/poll",
                &[("wait", "0"), ("commandID", &number)],
                false,
            ))
            .header("accept", "*/*")
            .header(PLATFORM_VERSION.0, PLATFORM_VERSION.1)
            .header(TARGET, player)
            .timeout(ANSWER_WAIT)
            .send()
            .await?;
        if !response.status().is_success() {
            return Ok(None);
        }
        Ok(parse_timeline(&response.text().await?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_comes_with_what_the_remote_control_asked() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<MediaContainer size="1">
<Command path="/player/playback/seekTo" queryOffset="60000" queryType="video" clientIdentifier="abc" deviceName="Tom &amp; Jerry&#39;s" commandID="2" />
</MediaContainer>"#;
        let command = parse_command(xml).unwrap();
        assert_eq!(command.path, "/player/playback/seekTo");
        assert_eq!(command.id, "2");
        assert_eq!(command.controller.as_deref(), Some("abc"));
        assert_eq!(command.number::<u64>("offset"), Some(60000));
        assert_eq!(command.param("type"), Some("video"));
        assert_eq!(command.param("deviceName"), None);
        assert_eq!(parse_command(""), None);
    }

    #[test]
    fn text_in_attributes_is_read_as_it_was_meant() {
        let found = elements(r#"<A b="1 &lt; 2 &amp; &#x41; &unknown; &" c='x'/><AB b="no"/>"#, "A");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0]["b"], "1 < 2 & A &unknown; &");
        assert_eq!(found[0]["c"], "x");
    }

    #[test]
    fn the_timeline_that_plays_is_the_one_that_counts() {
        let xml = r#"<MediaContainer location="fullScreenVideo" commandID="7">
<Timeline type="music" state="stopped"/>
<Timeline type="video" state="paused" time="61000" duration="120000" ratingKey="12" key="/library/metadata/12" playQueueID="5" playQueueItemID="88" volume="70" repeat="2" shuffle="0"/>
<Timeline type="photo" state="stopped"/>
</MediaContainer>"#;
        let timeline = parse_timeline(xml).unwrap();
        assert_eq!(timeline.kind, "video");
        assert!(timeline.paused);
        assert_eq!(timeline.time, 61000);
        assert_eq!(timeline.queue.as_deref(), Some("5"));
        assert_eq!(timeline.entry.as_deref(), Some("88"));
        assert_eq!(timeline.volume, Some(70));
        assert_eq!(timeline.repeat, Some(2));
        assert_eq!(
            parse_timeline(r#"<MediaContainer><Timeline type="video" state="stopped"/></MediaContainer>"#),
            None
        );
    }
}
