//! The live connection against a stand-in server that speaks the
//! `graphql-transport-ws` protocol.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use girens_ister::live::{Channel, Subscription, Tokens, Update};
use serde_json::{json, Value};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

type Socket = WebSocketStream<TcpStream>;

/// Listens where a server would, and gives the address of its API.
async fn listen() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    (listener, url)
}

/// Takes the next connection, and tells what was asked at the handshake.
async fn accept(listener: &TcpListener) -> (Socket, String, String) {
    let (stream, _) = listener.accept().await.unwrap();
    let asked = Arc::new(std::sync::Mutex::new((String::new(), String::new())));
    let seen = asked.clone();
    let socket = tokio_tungstenite::accept_hdr_async(stream, move |request: &Request, mut response: Response| {
        let protocol = request
            .headers()
            .get("Sec-WebSocket-Protocol")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        response
            .headers_mut()
            .insert("Sec-WebSocket-Protocol", protocol.parse().unwrap());
        *seen.lock().unwrap() = (request.uri().path().to_owned(), protocol);
        Ok(response)
    })
    .await
    .unwrap();
    let (path, protocol) = asked.lock().unwrap().clone();
    (socket, path, protocol)
}

async fn read(socket: &mut Socket) -> Value {
    loop {
        match socket.next().await.unwrap().unwrap() {
            Message::Text(text) => return serde_json::from_str(text.as_str()).unwrap(),
            _ => continue,
        }
    }
}

async fn write(socket: &mut Socket, message: Value) {
    socket.send(Message::text(message.to_string())).await.unwrap();
}

/// Tokens `token-1`, `token-2`, …, one for every time one is asked for.
fn tokens() -> (Tokens, Arc<std::sync::Mutex<Vec<Option<String>>>>) {
    let count = Arc::new(AtomicUsize::new(0));
    let refused = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = refused.clone();
    let tokens: Tokens = Arc::new(move |rejected| {
        seen.lock().unwrap().push(rejected);
        let number = count.fetch_add(1, Ordering::SeqCst) + 1;
        Box::pin(async move { Ok(format!("token-{number}")) })
    });
    (tokens, refused)
}

/// Accepts the connection the way a server does, and gives the token.
async fn greet(socket: &mut Socket) -> String {
    let init = read(socket).await;
    assert_eq!(init["type"], "connection_init");
    write(socket, json!({ "type": "connection_ack" })).await;
    init["payload"]["Authorization"].as_str().unwrap().to_owned()
}

async fn next<T: serde::de::DeserializeOwned>(subscription: &mut Subscription<T>) -> Option<Update<T>> {
    tokio::time::timeout(Duration::from_secs(5), subscription.next())
        .await
        .expect("something is told in time")
}

#[tokio::test]
async fn tells_what_the_server_tells() {
    let (listener, url) = listen().await;
    let (tokens, _) = tokens();
    let channel = Channel::new(&format!("{url}/api/"), tokens);
    let mut commands: Subscription<Value> =
        channel.subscribe("subscription Commands($id: ID!) { commands(id: $id) { command } }", json!({ "id": "7" }));

    let (mut socket, path, protocol) = accept(&listener).await;
    assert_eq!(path, "/api/graphql");
    assert_eq!(protocol, "graphql-transport-ws");
    assert_eq!(greet(&mut socket).await, "Bearer token-1");

    let subscribe = read(&mut socket).await;
    assert_eq!(subscribe["type"], "subscribe");
    assert_eq!(subscribe["payload"]["variables"]["id"], "7");
    assert!(subscribe["payload"]["query"].as_str().unwrap().contains("commands(id: $id)"));
    assert_eq!(next(&mut commands).await, Some(Update::Resumed));

    // A ping of the protocol is answered, and is nothing to tell.
    write(&mut socket, json!({ "type": "ping" })).await;
    assert_eq!(read(&mut socket).await["type"], "pong");

    let id = subscribe["id"].clone();
    write(
        &mut socket,
        json!({ "type": "next", "id": id, "payload": { "data": { "commands": { "command": "PAUSE" } } } }),
    )
    .await;
    assert_eq!(
        next(&mut commands).await,
        Some(Update::Item(json!({ "command": "PAUSE" })))
    );

    // Dropping it ends it at the server, and with nothing left the
    // connection closes.
    drop(commands);
    let complete = read(&mut socket).await;
    assert_eq!(complete["type"], "complete");
    assert_eq!(complete["id"], id);
    loop {
        match socket.next().await {
            None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
            Some(Ok(_)) => continue,
        }
    }
}

#[tokio::test]
async fn connects_again_and_says_so() {
    let (listener, url) = listen().await;
    let (tokens, _) = tokens();
    let channel = Channel::new(&url, tokens);
    let mut sessions: Subscription<Value> = channel.subscribe("subscription Now { nowPlaying { title } }", json!({}));

    let (mut socket, ..) = accept(&listener).await;
    greet(&mut socket).await;
    let first = read(&mut socket).await;
    assert_eq!(next(&mut sessions).await, Some(Update::Resumed));
    drop(socket);

    let (mut socket, ..) = accept(&listener).await;
    assert_eq!(greet(&mut socket).await, "Bearer token-2");
    let again = read(&mut socket).await;
    assert_eq!(again["type"], "subscribe");
    assert_eq!(again["id"], first["id"]);
    assert_eq!(next(&mut sessions).await, Some(Update::Resumed));

    write(
        &mut socket,
        json!({ "type": "next", "id": again["id"], "payload": { "data": { "nowPlaying": [] } } }),
    )
    .await;
    assert_eq!(next(&mut sessions).await, Some(Update::Item(json!([]))));
}

#[tokio::test]
async fn asks_a_new_token_when_one_is_refused() {
    let (listener, url) = listen().await;
    let (tokens, refused) = tokens();
    let channel = Channel::new(&url, tokens);
    let _sessions: Subscription<Value> = channel.subscribe("subscription Now { nowPlaying { title } }", json!({}));

    let (mut socket, ..) = accept(&listener).await;
    read(&mut socket).await;
    socket
        .close(Some(CloseFrame {
            code: CloseCode::Library(4401),
            reason: "Unauthorized".into(),
        }))
        .await
        .unwrap();

    let (mut socket, ..) = accept(&listener).await;
    assert_eq!(greet(&mut socket).await, "Bearer token-2");
    assert_eq!(*refused.lock().unwrap(), vec![None, Some("token-1".to_owned())]);
}

#[tokio::test]
async fn a_refused_subscription_is_over() {
    let (listener, url) = listen().await;
    let (tokens, _) = tokens();
    let channel = Channel::new(&url, tokens);
    let mut other: Subscription<Value> = channel.subscribe("subscription Now { nowPlaying { title } }", json!({}));
    let mut device: Subscription<Value> =
        channel.subscribe("subscription Device { deviceCommands(deviceId: \"x\") { command } }", json!({}));

    let (mut socket, ..) = accept(&listener).await;
    greet(&mut socket).await;
    let first = read(&mut socket).await;
    let second = read(&mut socket).await;
    assert_eq!(next(&mut device).await, Some(Update::Resumed));
    write(
        &mut socket,
        json!({ "type": "error", "id": second["id"], "payload": [{ "message": "Forbidden" }] }),
    )
    .await;
    assert_eq!(next(&mut device).await, None);

    // The other one goes on.
    assert_eq!(next(&mut other).await, Some(Update::Resumed));
    write(
        &mut socket,
        json!({ "type": "next", "id": first["id"], "payload": { "data": { "nowPlaying": [] } } }),
    )
    .await;
    assert_eq!(next(&mut other).await, Some(Update::Item(json!([]))));
}
