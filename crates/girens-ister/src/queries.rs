//! The GraphQL documents sent to the server.
//!
//! Each is a complete document: the operation followed by the fragments it
//! uses. The tests check all of them against the server's schema.

macro_rules! document {
    ($operation:expr $(, $fragment:ident)*) => {
        concat!($operation $(, "\n", $fragment!())*)
    };
}

macro_rules! image {
    () => {
        "fragment Img on Image { id type selected directory { servingNode { url } } }"
    };
}
macro_rules! metadata {
    () => {
        "fragment Meta on Metadata { language title description released genre }"
    };
}
macro_rules! status {
    () => {
        "fragment Status on WatchStatus { id watched progressInMilliseconds updatedAt }"
    };
}
macro_rules! file {
    () => {
        "fragment File on MediaFile { id size durationInMilliseconds format \
         directory { servingNode { url } } \
         mediaFileStreams { id streamIndex codecName codecType width height language title } \
         segments { type startInMilliseconds endInMilliseconds episodeId } }"
    };
}
/// A file as far as a list needs it: how long it plays. What it holds is
/// asked for when the item itself is.
macro_rules! file_brief {
    () => {
        "fragment File on MediaFile { id durationInMilliseconds }"
    };
}
macro_rules! movie {
    () => {
        "fragment MovieF on Movie { id name releaseYear rating images { ...Img } \
         metadata { ...Meta } watchStatus { ...Status } mediaFile { ...File } }"
    };
}
macro_rules! show {
    () => {
        "fragment ShowF on Show { id name releaseYear rating images { ...Img } metadata { ...Meta } }"
    };
}
macro_rules! episode {
    () => {
        "fragment EpisodeF on Episode { id number rating season { id number } \
         show { id name images { ...Img } } images { ...Img } metadata { ...Meta } \
         watchStatus { ...Status } mediaFile { ...File } \
         mediaFileParts { startInMilliseconds durationInMilliseconds mediaFile { id } } }"
    };
}
macro_rules! artist {
    () => {
        "fragment ArtistF on Person { id name images { ...Img } metadata { ...Meta } }"
    };
}
macro_rules! album {
    () => {
        "fragment AlbumF on Album { id name releaseYear rating artist { id name } images { ...Img } }"
    };
}
macro_rules! track {
    () => {
        "fragment TrackF on Track { id number discNumber rating playCount artist { id name } \
         album { id name images { ...Img } } metadata { ...Meta } mediaFile { ...File } }"
    };
}
macro_rules! book {
    () => {
        "fragment BookF on Book { id title releaseYear rating author { id name } \
         images { ...Img } chapters { id } }"
    };
}
macro_rules! chapter {
    () => {
        "fragment ChapterF on Chapter { id number author { id name } \
         book { id title images { ...Img } } metadata { ...Meta } \
         watchStatus { ...Status } mediaFile { ...File } }"
    };
}
macro_rules! podcast {
    () => {
        "fragment PodcastF on Podcast { id title author rating images { ...Img } }"
    };
}
macro_rules! podcast_episode {
    () => {
        "fragment PodcastEpisodeF on PodcastEpisode { id episodeNumber downloaded \
         durationInMilliseconds podcast { id title author images { ...Img } } \
         metadata { ...Meta } watchStatus { ...Status } mediaFile { ...File } }"
    };
}
macro_rules! queue {
    () => {
        "fragment Queue on PlayQueue { id currentItemId shuffle \
         playQueueItems { id type movie { ...MovieF } episode { ...EpisodeF } track { ...TrackF } \
         chapter { ...ChapterF } podcastEpisode { ...PodcastEpisodeF } } }"
    };
}

pub const ME: &str = "query Me { me { id name email } }";

pub const LIBRARIES: &str = "query Libraries { libraries { id name type } }";

pub const USER_SETTINGS: &str = "query UserSettings { userSettings { \
     preferredAudioLanguages preferredSubtitleLanguages hideSubtitlesMatchingAudio autoSkipIntro } }";

pub const CREATE_STREAM_TOKEN: &str = "mutation CreateStreamToken { createStreamToken { token } }";

pub const MOVIES: &str = document!(
    "query Movies($library: ID, $page: Int, $size: Int, $sorting: SortingEnum, $order: SortingOrder) { \
     movies(libraryId: $library, page: $page, size: $size, sorting: $sorting, sortingOrder: $order) { \
     totalElements content { ...MovieF } } }",
    movie,
    image,
    metadata,
    status,
    file_brief
);

pub const SHOWS: &str = document!(
    "query Shows($library: ID, $page: Int, $size: Int, $sorting: SortingEnum, $order: SortingOrder) { \
     shows(libraryId: $library, page: $page, size: $size, sorting: $sorting, sortingOrder: $order) { \
     totalElements content { ...ShowF } } }",
    show,
    image,
    metadata
);

pub const ARTISTS: &str = document!(
    "query Artists($library: ID, $page: Int, $size: Int, $sorting: SortingEnum, $order: SortingOrder) { \
     persons(libraryId: $library, page: $page, size: $size, sorting: $sorting, sortingOrder: $order) { \
     totalElements content { ...ArtistF } } }",
    artist,
    image,
    metadata
);

pub const ALBUMS: &str = document!(
    "query Albums($library: ID, $artist: ID, $page: Int, $size: Int, $sorting: SortingEnum, $order: SortingOrder) { \
     albums(libraryId: $library, artistId: $artist, page: $page, size: $size, sorting: $sorting, sortingOrder: $order) { \
     totalElements content { ...AlbumF } } }",
    album,
    image
);

pub const TRACKS: &str = document!(
    "query Tracks($artist: ID, $page: Int, $size: Int) { \
     tracks(artistId: $artist, page: $page, size: $size) { totalElements content { ...TrackF } } }",
    track,
    image,
    metadata,
    file_brief
);

pub const MOVIE: &str = document!(
    "query Movie($id: ID) { movieById(id: $id) { ...MovieF } }",
    movie,
    image,
    metadata,
    status,
    file
);

/// A show with what tells how much of it was watched.
pub const SHOW: &str = document!(
    "query Show($id: ID) { showById(id: $id) { ...ShowF \
     seasons { id number episodes { id watchStatus { watched } } } } }",
    show,
    image,
    metadata
);

pub const SHOW_EPISODES: &str = document!(
    "query ShowEpisodes($id: ID) { showById(id: $id) { episodes { ...EpisodeF } } }",
    episode,
    image,
    metadata,
    status,
    file_brief
);

pub const SEASON: &str = document!(
    "query Season($id: ID) { seasonById(id: $id) { id number show { ...ShowF } \
     episodes { ...EpisodeF } } }",
    show,
    episode,
    image,
    metadata,
    status,
    file_brief
);

pub const EPISODE: &str = document!(
    "query Episode($id: ID) { episodeById(id: $id) { ...EpisodeF } }",
    episode,
    image,
    metadata,
    status,
    file
);

pub const ARTIST: &str = document!(
    "query Artist($id: ID) { personById(id: $id) { ...ArtistF albums { ...AlbumF } } }",
    artist,
    album,
    image,
    metadata
);

pub const ALBUM: &str = document!(
    "query Album($id: ID) { albumById(id: $id) { ...AlbumF tracks { ...TrackF } } }",
    album,
    track,
    image,
    metadata,
    file_brief
);

pub const TRACK: &str = document!(
    "query Track($id: ID) { trackById(id: $id) { ...TrackF } }",
    track,
    image,
    metadata,
    file
);

pub const BOOKS: &str = document!(
    "query Books($library: ID, $page: Int, $size: Int, $sorting: SortingEnum, $order: SortingOrder) { \
     books(libraryId: $library, page: $page, size: $size, sorting: $sorting, sortingOrder: $order) { \
     totalElements content { ...BookF } } }",
    book,
    image
);

pub const BOOK: &str = document!(
    "query Book($id: ID) { bookById(id: $id) { ...BookF chapters { ...ChapterF } } }",
    book,
    chapter,
    image,
    metadata,
    status,
    file_brief
);

pub const CHAPTER: &str = document!(
    "query Chapter($id: ID) { chapterById(id: $id) { ...ChapterF } }",
    chapter,
    image,
    metadata,
    status,
    file
);

pub const PODCASTS: &str = document!(
    "query Podcasts($library: ID, $page: Int, $size: Int, $sorting: SortingEnum, $order: SortingOrder) { \
     podcasts(libraryId: $library, page: $page, size: $size, sorting: $sorting, sortingOrder: $order) { \
     totalElements content { ...PodcastF } } }",
    podcast,
    image
);

pub const PODCAST: &str = document!(
    "query Podcast($id: ID) { podcastById(id: $id) { ...PodcastF } }",
    podcast,
    image
);

pub const PODCAST_EPISODES: &str = document!(
    "query PodcastEpisodes($podcast: ID!, $page: Int, $size: Int) { \
     podcastEpisodes(podcastId: $podcast, page: $page, size: $size) { \
     totalElements content { ...PodcastEpisodeF } } }",
    podcast_episode,
    image,
    metadata,
    status,
    file_brief
);

pub const PODCAST_EPISODE: &str = document!(
    "query PodcastEpisode($id: ID) { podcastEpisodeById(id: $id) { ...PodcastEpisodeF } }",
    podcast_episode,
    image,
    metadata,
    status,
    file
);

pub const RECENTLY_WATCHED: &str = document!(
    "query RecentlyWatched($library: ID) { recentlyWatched(libraryId: $library) { \
     type movie { ...MovieF } episode { ...EpisodeF } chapter { ...ChapterF } \
     podcastEpisode { ...PodcastEpisodeF } } }",
    chapter,
    podcast_episode,
    movie,
    episode,
    image,
    metadata,
    status,
    file_brief
);

pub const SEARCH: &str = document!(
    "query Search($term: String!, $size: Int) { search(term: $term, size: $size) { __typename \
     ... on Movie { ...MovieF } ... on Show { ...ShowF } ... on Episode { ...EpisodeF } \
     ... on Person { ...ArtistF } ... on Album { ...AlbumF } ... on Track { ...TrackF } } }",
    movie,
    show,
    episode,
    artist,
    album,
    track,
    image,
    metadata,
    status,
    file_brief
);

pub const PLAYLISTS: &str = document!(
    "query Playlists { playlists { id name type libraryType itemCount coverImages { ...Img } } }",
    image
);

pub const PLAYLIST: &str = document!(
    "query Playlist($id: ID!) { playlistById(id: $id) { id name type libraryType itemCount \
     coverImages { ...Img } \
     items { id type movie { ...MovieF } episode { ...EpisodeF } track { ...TrackF } } } }",
    movie,
    episode,
    track,
    image,
    metadata,
    status,
    file_brief
);

pub const CREATE_PLAY_QUEUE: &str = document!(
    "mutation CreatePlayQueue($input: CreatePlayQueueInput!) { createPlayQueue(input: $input) { ...Queue } }",
    queue,
    chapter,
    podcast_episode,
    movie,
    episode,
    track,
    image,
    metadata,
    status,
    file_brief
);

pub const GET_PLAY_QUEUE: &str = document!(
    "query GetPlayQueue($id: ID!) { getPlayQueue(id: $id) { ...Queue } }",
    queue,
    chapter,
    podcast_episode,
    movie,
    episode,
    track,
    image,
    metadata,
    status,
    file_brief
);

pub const ADD_PLAY_QUEUE_ITEM: &str = document!(
    "mutation AddPlayQueueItem($queue: ID!, $type: MediaType!, $id: ID!, $after: ID) { \
     addPlayQueueItem(playQueueId: $queue, mediaType: $type, mediaId: $id, \
     afterPlayQueueItemId: $after) { ...Queue } }",
    queue,
    chapter,
    podcast_episode,
    movie,
    episode,
    track,
    image,
    metadata,
    status,
    file_brief
);

pub const ADD_PLAYLIST_ITEM: &str = "mutation AddPlaylistItem($playlist: ID!, $id: ID!) { \
     addPlaylistItem(playlistId: $playlist, mediaId: $id) { id } }";

/// Reports the position; also what keeps the session of the player alive.
pub const UPDATE_PLAY_QUEUE: &str = "mutation UpdatePlayQueue($id: ID!, $item: ID!, $progress: Int!, \
     $settings: StreamSettingsInput, $state: PlayState, $device: ID, $anchorPosition: Int, \
     $anchorTime: Float, $repeat: RepeatMode, $volume: Int) { \
     updatePlayQueue(id: $id, playQueueItemId: $item, progressInMilliseconds: $progress, \
     streamSettings: $settings, playState: $state, deviceId: $device, \
     anchorPositionMs: $anchorPosition, anchorServerTimeMs: $anchorTime, repeatMode: $repeat, \
     volume: $volume) { id } }";

pub const MARK_PLAYED: &str = "mutation MarkPlayed($type: MediaType!, $id: ID!) { \
     markPlayed(mediaType: $type, mediaId: $id) { id } }";

pub const PLAYBACK_HISTORY: &str = "query PlaybackHistory($type: MediaType!, $id: ID!) { \
     playbackHistory(mediaType: $type, mediaId: $id) { id } }";

pub const DELETE_WATCH_STATUS: &str =
    "mutation DeleteWatchStatus($id: ID!) { deleteWatchStatus(id: $id) }";

pub const SET_RATING: &str = "mutation SetRating($type: RatingMediaType!, $id: ID!, $rating: Int) { \
     setRating(mediaType: $type, mediaId: $id, rating: $rating) }";

/// Every document, for the tests.
/// [`UPDATE_PLAY_QUEUE`] for a server from before 6.3, which does not know
/// of the volume.
pub const UPDATE_PLAY_QUEUE_PLAIN: &str = "mutation UpdatePlayQueue($id: ID!, $item: ID!, \
     $progress: Int!, $settings: StreamSettingsInput, $state: PlayState, $device: ID, \
     $anchorPosition: Int, $anchorTime: Float, $repeat: RepeatMode) { \
     updatePlayQueue(id: $id, playQueueItemId: $item, progressInMilliseconds: $progress, \
     streamSettings: $settings, playState: $state, deviceId: $device, \
     anchorPositionMs: $anchorPosition, anchorServerTimeMs: $anchorTime, repeatMode: $repeat) \
     { id } }";

// Devices, what plays where, and playing along
//
// A server from before 6.3 does not know of the volume and refuses a
// document that names it, so those that do come without it as well.

/// Only a server that knows of the volume takes this.
pub const KNOWS_VOLUME: &str =
    "query KnowsVolume { serverActivitySnapshot { nowPlaying { volume } } }";

macro_rules! session {
    () => {
        "fragment Session on PlaybackSession { playQueueId playQueueItemId userId userName \
         mediaType mediaId title durationInMilliseconds mediaFileId artworkImageId \
         progressInMilliseconds playState updatedAt controllable followerCount deviceId \
         deviceName anchorPositionMs anchorServerTimeMs repeatMode volume activityKind }"
    };
}
macro_rules! session_plain {
    () => {
        "fragment Session on PlaybackSession { playQueueId playQueueItemId userId userName \
         mediaType mediaId title durationInMilliseconds mediaFileId artworkImageId \
         progressInMilliseconds playState updatedAt controllable followerCount deviceId \
         deviceName anchorPositionMs anchorServerTimeMs repeatMode activityKind }"
    };
}
macro_rules! device {
    () => {
        "fragment Device on Device { deviceId name platform online lastSeenAt }"
    };
}
macro_rules! sharing {
    () => {
        "fragment Sharing on PlaybackSharingSettings { nowPlayingScope controlScope \
         nowPlayingAllowedUserIds controlAllowedUserIds }"
    };
}

pub const REGISTER_DEVICE: &str = document!(
    "mutation RegisterDevice($device: ID!, $name: String!) { \
     registerDevice(deviceId: $device, name: $name, platform: LINUX) { ...Device } }",
    device
);

pub const PING_DEVICE: &str =
    "mutation PingDevice($device: ID!) { pingDevice(deviceId: $device) }";

pub const RENAME_DEVICE: &str = document!(
    "mutation RenameDevice($device: ID!, $name: String!) { \
     renameDevice(deviceId: $device, name: $name) { ...Device } }",
    device
);

pub const REMOVE_DEVICE: &str =
    "mutation RemoveDevice($device: ID!) { removeDevice(deviceId: $device) }";

pub const MY_DEVICES: &str = document!("query MyDevices { myDevices { ...Device } }", device);

pub const SEND_DEVICE_COMMAND: &str = "mutation SendDeviceCommand($device: ID!, \
     $command: DeviceCommandType!, $type: MediaType, $id: ID, $start: ID, $queue: ID, \
     $position: Float, $target: ID) { \
     sendDeviceCommand(deviceId: $device, command: $command, mediaType: $type, mediaId: $id, \
     startId: $start, playQueueId: $queue, positionInMilliseconds: $position, \
     targetDeviceId: $target) }";

pub const DEVICE_COMMANDS: &str = "subscription DeviceCommands($device: ID!) { \
     deviceCommands(deviceId: $device) { command mediaType mediaId startId playQueueId \
     positionInMilliseconds targetDeviceId timestamp } }";

pub const NOW_PLAYING: &str = document!(
    "query NowPlaying { serverActivitySnapshot { nowPlaying { ...Session } } }",
    session
);

pub const NOW_PLAYING_CHANGES: &str = document!(
    "subscription NowPlayingChanges { nowPlaying { ...Session } }",
    session
);

pub const NOW_PLAYING_PLAIN: &str = document!(
    "query NowPlaying { serverActivitySnapshot { nowPlaying { ...Session } } }",
    session_plain
);

pub const NOW_PLAYING_CHANGES_PLAIN: &str = document!(
    "subscription NowPlayingChanges { nowPlaying { ...Session } }",
    session_plain
);

pub const SEND_PLAYBACK_COMMAND_PLAIN: &str = "mutation SendPlaybackCommand($queue: ID!, \
     $command: PlaybackCommandType!, $position: Int, $item: ID, $repeat: RepeatMode) { \
     sendPlaybackCommand(playQueueId: $queue, command: $command, \
     positionInMilliseconds: $position, playQueueItemId: $item, repeatMode: $repeat) }";

pub const PLAYBACK_COMMANDS_PLAIN: &str = "subscription PlaybackCommands($queue: ID!) { \
     playbackCommands(playQueueId: $queue) { command positionInMilliseconds playQueueItemId \
     targetDeviceId repeatMode timestamp } }";

pub const SEND_PLAYBACK_COMMAND: &str = "mutation SendPlaybackCommand($queue: ID!, \
     $command: PlaybackCommandType!, $position: Int, $item: ID, $repeat: RepeatMode, \
     $volume: Int) { \
     sendPlaybackCommand(playQueueId: $queue, command: $command, \
     positionInMilliseconds: $position, playQueueItemId: $item, repeatMode: $repeat, \
     volume: $volume) }";

pub const PLAYBACK_COMMANDS: &str = "subscription PlaybackCommands($queue: ID!) { \
     playbackCommands(playQueueId: $queue) { command positionInMilliseconds playQueueItemId \
     targetDeviceId repeatMode volume timestamp } }";

pub const REMOVE_PLAY_QUEUE_ITEM: &str = document!(
    "mutation RemovePlayQueueItem($queue: ID!, $item: ID!) { \
     removePlayQueueItem(playQueueId: $queue, playQueueItemId: $item) { ...Queue } }",
    queue,
    chapter,
    podcast_episode,
    movie,
    episode,
    track,
    image,
    metadata,
    status,
    file_brief
);

pub const FOLLOW_PLAY_QUEUE: &str = "mutation FollowPlayQueue($queue: ID!, $device: String!, \
     $active: Boolean!) { \
     followPlayQueue(playQueueId: $queue, deviceId: $device, active: $active) }";

pub const SESSION_FOLLOWERS: &str = "query SessionFollowers($queue: ID!) { \
     sessionFollowers(playQueueId: $queue) { userId userName deviceId deviceName since } }";

pub const REMOVE_FOLLOWER: &str = "mutation RemoveFollower($queue: ID!, $user: ID!, \
     $device: String) { removeFollower(playQueueId: $queue, userId: $user, deviceId: $device) }";

pub const SHARING: &str = document!(
    "query Sharing { playbackSharingSettings { ...Sharing } shareableUsers { id name } }",
    sharing
);

pub const UPDATE_SHARING: &str = document!(
    "mutation UpdateSharing($input: PlaybackSharingSettingsInput!) { \
     updatePlaybackSharingSettings(input: $input) { ...Sharing } }",
    sharing
);

pub const SET_SESSION_SHARING: &str = "mutation SetSessionSharing($queue: ID!, \
     $scope: RemoteControlScope, $users: [ID!]) { \
     setSessionSharing(playQueueId: $queue, controlScope: $scope, allowedUserIds: $users) }";

pub const ALL: &[&str] = &[
    ME,
    LIBRARIES,
    USER_SETTINGS,
    CREATE_STREAM_TOKEN,
    MOVIES,
    SHOWS,
    ARTISTS,
    ALBUMS,
    TRACKS,
    MOVIE,
    SHOW,
    SHOW_EPISODES,
    SEASON,
    EPISODE,
    ARTIST,
    ALBUM,
    TRACK,
    BOOKS,
    BOOK,
    CHAPTER,
    PODCASTS,
    PODCAST,
    PODCAST_EPISODES,
    PODCAST_EPISODE,
    RECENTLY_WATCHED,
    SEARCH,
    PLAYLISTS,
    PLAYLIST,
    CREATE_PLAY_QUEUE,
    GET_PLAY_QUEUE,
    ADD_PLAY_QUEUE_ITEM,
    ADD_PLAYLIST_ITEM,
    UPDATE_PLAY_QUEUE,
    UPDATE_PLAY_QUEUE_PLAIN,
    KNOWS_VOLUME,
    NOW_PLAYING_PLAIN,
    NOW_PLAYING_CHANGES_PLAIN,
    SEND_PLAYBACK_COMMAND_PLAIN,
    PLAYBACK_COMMANDS_PLAIN,
    MARK_PLAYED,
    PLAYBACK_HISTORY,
    DELETE_WATCH_STATUS,
    SET_RATING,
    REGISTER_DEVICE,
    PING_DEVICE,
    RENAME_DEVICE,
    REMOVE_DEVICE,
    MY_DEVICES,
    SEND_DEVICE_COMMAND,
    DEVICE_COMMANDS,
    NOW_PLAYING,
    NOW_PLAYING_CHANGES,
    SEND_PLAYBACK_COMMAND,
    PLAYBACK_COMMANDS,
    REMOVE_PLAY_QUEUE_ITEM,
    FOLLOW_PLAY_QUEUE,
    SESSION_FOLLOWERS,
    REMOVE_FOLLOWER,
    SHARING,
    UPDATE_SHARING,
    SET_SESSION_SHARING,
];
