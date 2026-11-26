//! Localhost transport tests. No audio, MIDI, or external services are used.

use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use lambda_client::{
    Connection, ConnectionState, FileStore, PING_INTERVAL, RECONNECT_MAX, RemoteError, RemoteLink,
    SILENCE_LIMIT,
};
use lambda_host::clients::{Hub, Inbound, Inbox};
use lambda_host::server::local::{self, LocalError, PairFor};
use lambda_host::server::{
    MAX_FRAME_BYTES, MAX_PAIRING_ATTEMPTS, PairingCode, Server, ServerConfig, ServerError,
};
use lambda_model::cbor;
use lambda_protocol::{
    Access, ClientHello, ClientMessage, ClientToken, ClientsRequest, EngineHello, EngineId,
    EngineMessage, Failure, HostRequest, PROTOCOL_VERSION, RefusalReason, Request, RequestId,
    Response, RunId, ShowRequest,
};
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

const WAIT: Duration = Duration::from_secs(3);

struct Fixture {
    root: PathBuf,
    config: ServerConfig,
    server: Server,
    hub: Hub,
    stop: Arc<AtomicBool>,
    control: Option<JoinHandle<()>>,
    detached: Arc<AtomicBool>,
}

impl Fixture {
    fn new() -> Self {
        Self::configured(false, true)
    }

    fn configured(advertise: bool, pairing: bool) -> Self {
        let root =
            std::env::temp_dir().join(format!("lambda-server-test-{}", uuid::Uuid::now_v7()));
        let config = ServerConfig {
            bind: std::net::Ipv4Addr::LOCALHOST,
            advertise,
            pairing,
            data_dir: root.join("host"),
            port: 0,
            engine_name: "Test engine".into(),
            engine_id: EngineId(uuid::Uuid::now_v7()),
            web: None,
        };
        let (hub, mut inbox) = Inbox::new();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let engine_id = config.engine_id;
        let detached = Arc::new(AtomicBool::new(false));
        let detached_client = Arc::clone(&detached);
        let control = thread::spawn(move || {
            while !stopping.load(Ordering::Relaxed) {
                for event in inbox.wait(Duration::from_millis(5)) {
                    match event {
                        Inbound::Message(id, ClientMessage::Hello(hello)) => {
                            assert_eq!(hello.token, None, "tokens must not reach the hub");
                            inbox.send(
                                id,
                                EngineMessage::Hello(EngineHello {
                                    version: PROTOCOL_VERSION,
                                    engine: engine_id,
                                    run: RunId(uuid::Uuid::nil()),
                                }),
                            );
                        }
                        Inbound::Message(id, ClientMessage::Request(_, Request::Subscribe(_))) => {
                            let meter = EngineMessage::Meters(lambda_protocol::MeterFrame {
                                strips: vec![
                                    lambda_protocol::StripMeters {
                                        strip: lambda_model::StripRef::Channel(
                                            lambda_model::ChannelId::generate()
                                        ),
                                        input: vec![0.0; 2],
                                        pre_fader: vec![0.0; 2],
                                        post_fader: vec![0.0; 2],
                                        reduction: Vec::new(),
                                        automix: None,
                                        automix_open: false,
                                    };
                                    128
                                ],
                                ..lambda_protocol::MeterFrame::default()
                            });
                            // An accelerated producer exercises the backlog cap, not TCP buffer sizes.
                            for _ in 0..512 {
                                inbox.send(id, meter.clone());
                            }
                        }
                        Inbound::Message(
                            id,
                            ClientMessage::Request(
                                request,
                                Request::Host(HostRequest::Clients(clients)),
                            ),
                        ) => {
                            let answer = inbox.clients_request(clients);
                            inbox.send(id, EngineMessage::Response(request, Box::new(answer)));
                        }
                        Inbound::Message(id, ClientMessage::Request(request, _)) => {
                            inbox.send(
                                id,
                                EngineMessage::Response(request, Box::new(Response::Done)),
                            );
                        }
                        // The server answers pings itself.
                        Inbound::Message(_, ClientMessage::Ping) => {}
                        Inbound::Detached(_) => {
                            detached_client.store(true, Ordering::Release);
                        }
                    }
                }
            }
        });
        let server = Server::start(hub.clone(), config.clone()).unwrap();
        Self {
            root,
            config,
            server,
            hub,
            stop,
            control: Some(control),
            detached,
        }
    }

    fn address(&self) -> SocketAddr {
        SocketAddr::from((Ipv4Addr::LOCALHOST, self.server.local_addr().port()))
    }

    fn client_dir(&self) -> PathBuf {
        self.root.join("client")
    }

    fn request_code(&self) -> PairingCode {
        assert!(matches!(
            RemoteLink::connect(
                self.address(),
                None,
                "Test client",
                &FileStore::new(self.client_dir())
            ),
            Err(RemoteError::PairingRequired)
        ));
        self.server.recv_pairing_timeout(WAIT).unwrap().code
    }

    fn pair(&self) -> RemoteLink {
        let code = self.request_code();
        let link = RemoteLink::connect(
            self.address(),
            Some(code),
            "Test client",
            &FileStore::new(self.client_dir()),
        )
        .unwrap();
        assert_hello(&link, self.config.engine_id);
        link
    }

    fn credential_file(&self) -> PathBuf {
        std::fs::read_dir(self.client_dir())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "client")
            })
            .unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.stop().unwrap();
        self.stop.store(true, Ordering::Relaxed);
        if let Some(control) = self.control.take() {
            control.join().unwrap();
        }
        std::fs::remove_dir_all(&self.root).unwrap();
    }
}

fn hello() -> ClientMessage {
    ClientMessage::Hello(ClientHello {
        version: PROTOCOL_VERSION,
        token: None,
    })
}

/// Says hello on `link`: the server's access message, then the engine
/// hello, come. Returns the access.
fn assert_hello(link: &RemoteLink, engine: EngineId) -> Access {
    link.send(hello()).unwrap();
    let Some(EngineMessage::Access(access)) = link.recv_timeout(WAIT).unwrap() else {
        panic!("the access comes first");
    };
    assert!(
        matches!(link.recv_timeout(WAIT).unwrap(), Some(EngineMessage::Hello(hello)) if hello.engine == engine)
    );
    access
}

/// The pin is the actual certificate digest; raw credentials remain only on the client.
#[test]
fn first_pairing_saves_pin_and_only_hashed_server_tokens() {
    let fixture = Fixture::new();
    let link = fixture.pair();
    assert_eq!(
        link.certificate_fingerprint(),
        fixture.server.certificate_fingerprint()
    );
    let credentials = std::fs::read(fixture.credential_file()).unwrap();
    assert_eq!(credentials.len(), 65);
    assert_eq!(&credentials[33..], fixture.server.certificate_fingerprint());
    let hashes: Vec<_> = std::fs::read_dir(fixture.config.data_dir.join("clients"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "token")
        })
        .map(|path| std::fs::read(path).unwrap())
        .collect();
    assert_eq!(hashes.len(), 1);
    assert_eq!(hashes[0].len(), 32);
    assert_ne!(hashes[0].as_slice(), &credentials[1..33]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(fixture.credential_file())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(fixture.config.data_dir.join("tls/identity.der"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}

/// Reconnecting never requests another code and keeps its original certificate pin.
#[test]
fn saved_token_reconnects_without_code() {
    let fixture = Fixture::new();
    drop(fixture.pair());
    while fixture.server.try_pairing().is_some() {}
    let link = RemoteLink::connect(
        fixture.address(),
        None,
        "Test client",
        &FileStore::new(fixture.client_dir()),
    )
    .unwrap();
    assert_hello(&link, fixture.config.engine_id);
    assert!(
        fixture
            .server
            .recv_pairing_timeout(Duration::from_millis(30))
            .is_none()
    );
}

/// A noninteractive host refuses new pairing without generating an unreadable code.
#[test]
fn disabled_pairing_refuses_new_clients_without_a_prompt() {
    let fixture = Fixture::configured(false, false);
    assert!(matches!(
        RemoteLink::connect(
            fixture.address(),
            None,
            "Test client",
            &FileStore::new(fixture.client_dir())
        ),
        Err(RemoteError::PairingLocked)
    ));
    assert!(fixture.server.try_pairing().is_none());
    fixture.server.reset_pairing().unwrap();
    assert!(matches!(
        RemoteLink::connect(
            fixture.address(),
            Some("123456".parse().unwrap()),
            "Test client",
            &FileStore::new(fixture.client_dir())
        ),
        Err(RemoteError::PairingLocked)
    ));
    assert!(fixture.server.try_pairing().is_none());
}

/// Repeated connections cannot reset the engine-wide attempt limit.
#[test]
fn wrong_codes_lock_pairing_even_for_the_right_code() {
    let fixture = Fixture::new();
    let code = fixture.request_code();
    let wrong = if code.to_string() == "000000" {
        "000001"
    } else {
        "000000"
    }
    .parse()
    .unwrap();
    for attempt in 1..=MAX_PAIRING_ATTEMPTS {
        let result = RemoteLink::connect(
            fixture.address(),
            Some(wrong),
            "Test client",
            &FileStore::new(fixture.client_dir()),
        );
        if attempt < MAX_PAIRING_ATTEMPTS {
            assert!(matches!(result, Err(RemoteError::WrongPairingCode)));
        } else {
            assert!(matches!(result, Err(RemoteError::PairingLocked)));
        }
    }
    assert!(matches!(
        RemoteLink::connect(
            fixture.address(),
            Some(code),
            "Test client",
            &FileStore::new(fixture.client_dir())
        ),
        Err(RemoteError::PairingLocked)
    ));
    fixture.server.reset_pairing().unwrap();
    while fixture.server.try_pairing().is_some() {}
    let fresh = fixture.request_code();
    let link = RemoteLink::connect(
        fixture.address(),
        Some(fresh),
        "Test client",
        &FileStore::new(fixture.client_dir()),
    )
    .unwrap();
    assert_hello(&link, fixture.config.engine_id);
}

/// A service without a terminal pairs a client with a code from the local
/// socket. A second engine on the same data directory cannot take the socket.
#[test]
fn the_local_socket_opens_pairing_on_a_server_without_pairing() {
    use std::os::unix::fs::PermissionsExt;
    let mut fixture = Fixture::configured(false, false);
    fixture.server.listen_local().unwrap();
    let data = fixture.config.data_dir.clone();
    let socket = data.join(local::SOCKET_NAME);
    let mode = std::fs::metadata(&socket).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let mut second = Server::start(fixture.hub.clone(), fixture.config.clone()).unwrap();
    assert!(matches!(
        second.listen_local(),
        Err(ServerError::LocalSocketInUse(_))
    ));
    second.stop().unwrap();

    let opened = local::open_pairing(&data, &PairFor::Full).unwrap();
    assert!(opened.valid_for > Duration::from_secs(290));
    assert_eq!(
        local::open_pairing(&data, &PairFor::Full).unwrap().code,
        opened.code
    );
    let link = RemoteLink::connect(
        fixture.address(),
        Some(opened.code),
        "Test client",
        &FileStore::new(fixture.client_dir()),
    )
    .unwrap();
    assert_eq!(assert_hello(&link, fixture.config.engine_id), Access::Full);

    fixture.server.stop().unwrap();
    assert!(!socket.exists());
    assert!(matches!(
        local::open_pairing(&data, &PairFor::Full),
        Err(LocalError::NotRunning(_))
    ));
}

/// The local socket does not reset the lock after five wrong codes.
#[test]
fn the_local_socket_keeps_the_pairing_lock() {
    let mut fixture = Fixture::configured(false, false);
    fixture.server.listen_local().unwrap();
    let data = fixture.config.data_dir.clone();
    let code = local::open_pairing(&data, &PairFor::Full).unwrap().code;
    let wrong = if code.to_string() == "000000" {
        "000001"
    } else {
        "000000"
    }
    .parse()
    .unwrap();
    for _ in 0..MAX_PAIRING_ATTEMPTS {
        assert!(
            RemoteLink::connect(
                fixture.address(),
                Some(wrong),
                "Test client",
                &FileStore::new(fixture.client_dir())
            )
            .is_err()
        );
    }
    assert!(matches!(
        local::open_pairing(&data, &PairFor::View),
        Err(LocalError::Locked)
    ));
}

/// Supplying a code cannot bypass an existing, mismatched pin.
#[test]
fn different_stored_fingerprint_refuses_server() {
    let fixture = Fixture::new();
    drop(fixture.pair());
    let path = fixture.credential_file();
    let mut credentials = std::fs::read(&path).unwrap();
    credentials[33] ^= 1;
    std::fs::write(path, credentials).unwrap();
    assert!(matches!(
        RemoteLink::connect(
            fixture.address(),
            Some("123456".parse().unwrap()),
            "Test client",
            &FileStore::new(fixture.client_dir())
        ),
        Err(RemoteError::CertificateChanged)
    ));
}

/// Both directions preserve FIFO order across more than one server poll batch.
#[test]
fn messages_round_trip_in_order() {
    let fixture = Fixture::new();
    let link = fixture.pair();
    for number in 0..100 {
        link.send(ClientMessage::Request(
            RequestId(number),
            Request::Show(ShowRequest::List),
        ))
        .unwrap();
    }
    for number in 0..100 {
        assert_eq!(
            link.recv_timeout(WAIT).unwrap(),
            Some(EngineMessage::Response(
                RequestId(number),
                Box::new(Response::Done)
            ))
        );
    }
    assert!(link.try_recv().unwrap().is_none());
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

type RawSocket = WebSocketStream<tokio_rustls::client::TlsStream<TcpStream>>;

async fn raw_socket(fixture: &Fixture, path: &str) -> RawSocket {
    tokio_tungstenite::client_async(
        format!("wss://localhost:{}{path}", fixture.address().port()),
        tls_stream(fixture).await,
    )
    .await
    .unwrap()
    .0
}

/// A TLS connection to the fixture's server that trusts its certificate.
async fn tls_stream(fixture: &Fixture) -> tokio_rustls::client::TlsStream<TcpStream> {
    let identity = std::fs::read(fixture.config.data_dir.join("tls/identity.der")).unwrap();
    let length = u32::from_be_bytes(identity[..4].try_into().unwrap()) as usize;
    let cert = CertificateDer::from(identity[4..4 + length].to_vec());
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert).unwrap();
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    let tcp = TcpStream::connect(fixture.address()).await.unwrap();
    TlsConnector::from(Arc::new(config))
        .connect(ServerName::try_from("localhost").unwrap(), tcp)
        .await
        .unwrap()
}

/// The whole HTTP response to `GET path`.
async fn get(fixture: &Fixture, path: &str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut tls = tls_stream(fixture).await;
    tls.write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut response = Vec::new();
    let _ = tokio::time::timeout(WAIT, tls.read_to_end(&mut response)).await;
    String::from_utf8_lossy(&response).into_owned()
}

/// Spec (remote-control.md, "Web client"): the control port serves the web
/// client's files by exact name, with their type and the page policy, and
/// still takes WebSocket upgrades. No other file is reachable.
#[test]
fn the_control_port_serves_the_web_client() {
    let mut fixture = Fixture::new();
    let web = fixture.config.data_dir.with_file_name("web");
    std::fs::create_dir_all(&web).unwrap();
    std::fs::write(web.join("index.html"), "<p>Lambda</p>").unwrap();
    std::fs::write(web.join("lambda_web_bg.wasm"), b"\0asm").unwrap();
    std::fs::write(web.join("notes.txt"), "not served").unwrap();
    fixture.server.stop().unwrap();
    fixture.server = Server::start(
        fixture.hub.clone(),
        ServerConfig {
            web: Some(web),
            ..fixture.config.clone()
        },
    )
    .unwrap();
    runtime().block_on(async {
        let index = get(&fixture, "/").await;
        assert!(index.starts_with("HTTP/1.1 200 OK\r\n"), "{index}");
        assert!(index.contains("Content-Type: text/html"), "{index}");
        assert!(
            index.contains("Content-Security-Policy: default-src 'self'"),
            "{index}"
        );
        assert!(index.ends_with("\r\n\r\n<p>Lambda</p>"), "{index}");
        let wasm = get(&fixture, "/lambda_web_bg.wasm").await;
        assert!(wasm.contains("Content-Type: application/wasm"), "{wasm}");
        for path in ["/notes.txt", "/../host/tls/identity.der", "/pair"] {
            let response = get(&fixture, path).await;
            assert!(response.starts_with("HTTP/1.1 404"), "{path}: {response}");
        }
        let mut control = raw_socket(&fixture, "/control").await;
        let _ = control.close(None).await;
    });
}

async fn binary(socket: &mut RawSocket) -> Vec<u8> {
    match tokio::time::timeout(WAIT, socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
    {
        Message::Binary(bytes) => bytes.to_vec(),
        message => panic!("expected binary message, got {message:?}"),
    }
}

/// Reads the access message, then the engine hello, after a raw hello.
async fn greeted(socket: &mut RawSocket) -> Access {
    let EngineMessage::Access(access) = cbor::decode(&binary(socket).await).unwrap() else {
        panic!("the access comes first");
    };
    assert!(matches!(
        cbor::decode::<EngineMessage>(&binary(socket).await).unwrap(),
        EngineMessage::Hello(_)
    ));
    access
}

fn stored_token(path: &Path) -> ClientToken {
    let bytes = std::fs::read(path).unwrap();
    ClientToken(bytes[1..33].try_into().unwrap())
}

/// The network frame cap applies before protocol decoding or hub attachment.
#[test]
fn oversized_frame_closes_connection() {
    let fixture = Fixture::new();
    runtime().block_on(async {
        let mut socket = raw_socket(&fixture, "/control").await;
        // Rejection can reset TCP before the client finishes writing the payload.
        let _ = socket
            .send(Message::Binary(vec![0; MAX_FRAME_BYTES + 1].into()))
            .await;
        let result = tokio::time::timeout(WAIT, socket.next()).await.unwrap();
        assert!(matches!(
            result,
            None | Some(Err(_) | Ok(Message::Close(_)))
        ));
    });
}

/// A missing or forged token cannot send a hello to the trusted hub.
#[test]
fn forged_token_is_refused_before_hub_attachment() {
    let fixture = Fixture::new();
    runtime().block_on(async {
        for token in [None, Some(ClientToken([7; 32]))] {
            let mut socket = raw_socket(&fixture, "/control").await;
            socket.send(Message::Binary(cbor::encode(&ClientMessage::Hello(ClientHello { version: PROTOCOL_VERSION, token })).into())).await.unwrap();
            assert!(matches!(cbor::decode::<EngineMessage>(&binary(&mut socket).await).unwrap(), EngineMessage::Refused(refusal) if refusal.reason == RefusalReason::Unauthorized));
        }
    });
}

/// The control path accepts saved tokens, but refuses a second hello on a session.
#[test]
fn authenticated_raw_client_uses_normal_protocol_and_cannot_hello_twice() {
    let fixture = Fixture::new();
    drop(fixture.pair());
    let token = stored_token(&fixture.credential_file());
    runtime().block_on(async {
        let mut socket = raw_socket(&fixture, "/control").await;
        let hello = cbor::encode(&ClientMessage::Hello(ClientHello {
            version: PROTOCOL_VERSION,
            token: Some(token),
        }));
        socket
            .send(Message::Binary(hello.clone().into()))
            .await
            .unwrap();
        greeted(&mut socket).await;
        socket.send(Message::Binary(hello.into())).await.unwrap();
        let result = tokio::time::timeout(WAIT, socket.next()).await.unwrap();
        assert!(matches!(
            result,
            None | Some(Err(_) | Ok(Message::Close(_)))
        ));
    });
}

/// Pending TLS sessions cannot consume an unbounded number of server tasks.
#[test]
fn pending_connection_cap_and_stop_close_waiting_sessions() {
    let mut fixture = Fixture::new();
    runtime().block_on(async {
        let mut pending = Vec::new();
        for _ in 0..8 {
            pending.push(TcpStream::connect(fixture.address()).await.unwrap());
        }
        let result = tokio::time::timeout(WAIT, raw_socket_result(&fixture))
            .await
            .unwrap();
        assert!(
            result.is_err(),
            "the ninth pending TLS handshake must be refused"
        );
        fixture.server.stop().unwrap();
        for mut socket in pending {
            use tokio::io::AsyncReadExt;
            let mut byte = [0];
            let result = tokio::time::timeout(WAIT, socket.read(&mut byte))
                .await
                .unwrap();
            assert!(matches!(result, Ok(0) | Err(_)));
        }
        fixture.server.stop().unwrap();
    });
}

async fn raw_socket_result(fixture: &Fixture) -> Result<(), std::io::Error> {
    use tokio::io::AsyncReadExt;
    // The TCP accept succeeds, but the server drops this socket before TLS.
    let mut socket = TcpStream::connect(fixture.address()).await?;
    let mut byte = [0];
    match socket.read(&mut byte).await {
        Ok(0) => Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "pending connection cap",
        )),
        Ok(_) => Ok(()),
        Err(error) => Err(error),
    }
}

/// Restarting the listener keeps both its TLS identity and its issued token digests.
#[test]
fn server_restart_keeps_identity_and_token_authorization() {
    let mut fixture = Fixture::new();
    drop(fixture.pair());
    let token = stored_token(&fixture.credential_file());
    let fingerprint = fixture.server.certificate_fingerprint();
    fixture.server.stop().unwrap();
    fixture.server = Server::start(fixture.hub.clone(), fixture.config.clone()).unwrap();
    assert_eq!(fixture.server.certificate_fingerprint(), fingerprint);
    runtime().block_on(async {
        let mut socket = raw_socket(&fixture, "/control").await;
        let hello = ClientMessage::Hello(ClientHello {
            version: PROTOCOL_VERSION,
            token: Some(token),
        });
        socket
            .send(Message::Binary(cbor::encode(&hello).into()))
            .await
            .unwrap();
        greeted(&mut socket).await;
    });
}

/// Interactive pair-code waits must not use token-client admission slots.
#[test]
fn paired_control_connects_when_pairing_wait_slots_are_full() {
    let fixture = Fixture::new();
    drop(fixture.pair());
    runtime().block_on(async {
        let mut waiting = Vec::new();
        for _ in 0..2 {
            let mut socket = raw_socket(&fixture, "/pair").await;
            socket
                .send(Message::Binary(
                    cbor::encode(&(0_u8, "Waiting client")).into(),
                ))
                .await
                .unwrap();
            assert_eq!(
                cbor::decode::<(u8, u16)>(&binary(&mut socket).await)
                    .unwrap()
                    .0,
                4
            );
            waiting.push(socket);
        }
        let link = RemoteLink::connect(
            fixture.address(),
            None,
            "Paired client",
            &FileStore::new(fixture.client_dir()),
        )
        .unwrap();
        assert_hello(&link, fixture.config.engine_id);
        drop(waiting);
    });
}

/// Unknown request values get a matching response; top-level extensions are ignored.
#[test]
fn unknown_request_values_receive_an_unsupported_response() {
    let fixture = Fixture::new();
    drop(fixture.pair());
    runtime().block_on(async {
        let mut socket = raw_socket(&fixture, "/control").await;
        let hello = ClientMessage::Hello(ClientHello {
            version: PROTOCOL_VERSION,
            token: Some(stored_token(&fixture.credential_file())),
        });
        socket
            .send(Message::Binary(cbor::encode(&hello).into()))
            .await
            .unwrap();
        greeted(&mut socket).await;
        socket
            .send(Message::Binary(vec![0x82, 0x18, 0x63, 0x00].into()))
            .await
            .unwrap(); // [99, 0]
        socket
            .send(Message::Binary(
                vec![0x83, 0x01, 0x07, 0x81, 0x18, 0x63].into(),
            ))
            .await
            .unwrap(); // [1, 7, [99]]
        assert_eq!(
            cbor::decode::<EngineMessage>(&binary(&mut socket).await).unwrap(),
            EngineMessage::Response(
                RequestId(7),
                Box::new(Response::Failed(lambda_protocol::Failure::Unsupported))
            )
        );
        socket
            .send(Message::Binary(
                cbor::encode(&ClientMessage::Request(
                    RequestId(8),
                    Request::Show(ShowRequest::List),
                ))
                .into(),
            ))
            .await
            .unwrap();
        assert_eq!(
            cbor::decode::<EngineMessage>(&binary(&mut socket).await).unwrap(),
            EngineMessage::Response(RequestId(8), Box::new(Response::Done))
        );
    });
}

/// A non-reading subscribed socket is detached when its bounded backlog fills.
#[test]
fn a_nonreading_meter_client_is_detached_within_the_write_deadline() {
    let fixture = Fixture::new();
    drop(fixture.pair());
    // Pairing's client must detach before the probe resets the signal.
    let deadline = std::time::Instant::now() + WAIT;
    while !fixture.detached.load(Ordering::Acquire) {
        assert!(std::time::Instant::now() < deadline);
        thread::park_timeout(Duration::from_millis(2));
    }
    fixture.detached.store(false, Ordering::Release);
    runtime().block_on(async {
        let mut socket = raw_socket(&fixture, "/control").await;
        let hello = ClientMessage::Hello(ClientHello {
            version: PROTOCOL_VERSION,
            token: Some(stored_token(&fixture.credential_file())),
        });
        socket
            .send(Message::Binary(cbor::encode(&hello).into()))
            .await
            .unwrap();
        greeted(&mut socket).await;
        socket
            .send(Message::Binary(
                cbor::encode(&ClientMessage::Request(
                    RequestId(1),
                    Request::Subscribe(lambda_protocol::Subscribe {
                        state: lambda_protocol::StateMode::Off,
                        meters: Vec::new(),
                        telemetry: false,
                        midi: false,
                        ..lambda_protocol::Subscribe::default()
                    }),
                ))
                .into(),
            ))
            .await
            .unwrap();
        // Do not read while the producer fills the queue.
        let deadline = std::time::Instant::now() + Duration::from_secs(7);
        while !fixture.detached.load(Ordering::Acquire) {
            assert!(
                std::time::Instant::now() < deadline,
                "the remote queue must detach the stalled client"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // Drain bytes already accepted by TCP; the session must then be closed.
        tokio::time::timeout(Duration::from_secs(6), async {
            while let Some(Ok(message)) = socket.next().await {
                if matches!(message, Message::Close(_)) {
                    break;
                }
            }
        })
        .await
        .unwrap();
    });
}

/// Waits until `connection` reaches `state`.
fn wait_for(connection: &Connection, state: ConnectionState, limit: Duration) {
    let deadline = std::time::Instant::now() + limit;
    while connection.state() != state {
        assert!(
            std::time::Instant::now() < deadline,
            "connection is {:?}, wanted {state:?}: {:?}",
            connection.state(),
            connection.failure()
        );
        thread::park_timeout(Duration::from_millis(5));
    }
}

/// Says hello on `connection` and waits for the engine's hello.
fn connection_hello(connection: &Connection, engine: EngineId) {
    connection.send(hello()).unwrap();
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        if let Some(EngineMessage::Hello(hello)) = connection.try_recv() {
            assert_eq!(hello.engine, engine);
            return;
        }
        assert!(std::time::Instant::now() < deadline, "no engine hello");
        thread::park_timeout(Duration::from_millis(2));
    }
}

/// A remote client must recover from an engine restart with no operator
/// action: the connection opens again with its stored token and no new
/// pairing code, and a new hello works.
#[test]
fn a_connection_opens_again_after_the_server_drops_the_link() {
    let mut fixture = Fixture::new();
    drop(fixture.pair());
    let address = fixture.address();
    let store = FileStore::new(fixture.client_dir());
    let connection =
        Connection::start(move || RemoteLink::connect(address, None, "Test client", &store));
    wait_for(&connection, ConnectionState::Connected, WAIT);
    connection_hello(&connection, fixture.config.engine_id);

    fixture.server.stop().unwrap();
    wait_for(&connection, ConnectionState::Connecting, WAIT);
    let config = ServerConfig {
        port: address.port(),
        ..fixture.config.clone()
    };
    fixture.server = Server::start(fixture.hub.clone(), config).unwrap();
    wait_for(
        &connection,
        ConnectionState::Connected,
        WAIT + RECONNECT_MAX,
    );
    connection_hello(&connection, fixture.config.engine_id);
}

/// A loopback TCP relay. [`Relay::cut`] makes its open links silent, as a
/// lost Wi-Fi link is: they stay open but carry nothing. New links pass.
struct Relay {
    address: SocketAddr,
    cut: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Relay {
    fn start(target: SocketAddr) -> Self {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let cut = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (cuts, stopped) = (Arc::clone(&cut), Arc::clone(&stop));
        let worker = thread::spawn(move || {
            let mut pipes = Vec::new();
            while !stopped.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((client, _)) => {
                        client.set_nonblocking(false).unwrap();
                        let server = std::net::TcpStream::connect(target).unwrap();
                        let generation = cuts.load(Ordering::Acquire);
                        let directions = [
                            (client.try_clone().unwrap(), server.try_clone().unwrap()),
                            (server, client),
                        ];
                        for (from, to) in directions {
                            let (cuts, stopped) = (Arc::clone(&cuts), Arc::clone(&stopped));
                            pipes.push(thread::spawn(move || {
                                relay_pipe(from, to, generation, &cuts, &stopped);
                            }));
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("relay accept failed: {error}"),
                }
            }
            for pipe in pipes {
                pipe.join().unwrap();
            }
        });
        Self {
            address,
            cut,
            stop,
            worker: Some(worker),
        }
    }

    fn cut(&self) {
        self.cut.fetch_add(1, Ordering::AcqRel);
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}

fn relay_pipe(
    mut from: std::net::TcpStream,
    mut to: std::net::TcpStream,
    generation: usize,
    cut: &AtomicUsize,
    stop: &AtomicBool,
) {
    use std::io::{Read, Write};
    from.set_read_timeout(Some(Duration::from_millis(10)))
        .unwrap();
    let mut buffer = [0; 16 * 1024];
    while !stop.load(Ordering::Relaxed) {
        if cut.load(Ordering::Acquire) > generation {
            thread::sleep(Duration::from_millis(10));
            continue;
        }
        match from.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                if to.write_all(&buffer[..read]).is_err() {
                    break;
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
        }
    }
    let _ = to.shutdown(std::net::Shutdown::Write);
}

/// A Wi-Fi loss leaves the TCP link open and silent. The keepalive must
/// end it within the silence limit, and the connection must open again
/// with no operator action.
#[test]
fn a_connection_opens_again_after_the_network_goes_silent() {
    let fixture = Fixture::new();
    let relay = Relay::start(fixture.address());
    let address = relay.address;
    let store = FileStore::new(fixture.client_dir());
    assert!(matches!(
        RemoteLink::connect(address, None, "Test client", &store),
        Err(RemoteError::PairingRequired)
    ));
    let code = fixture.server.recv_pairing_timeout(WAIT).unwrap().code;
    drop(RemoteLink::connect(address, Some(code), "Test client", &store).unwrap());
    let connection =
        Connection::start(move || RemoteLink::connect(address, None, "Test client", &store));
    wait_for(&connection, ConnectionState::Connected, WAIT);
    connection_hello(&connection, fixture.config.engine_id);

    relay.cut();
    wait_for(
        &connection,
        ConnectionState::Connecting,
        SILENCE_LIMIT + PING_INTERVAL + WAIT,
    );
    wait_for(
        &connection,
        ConnectionState::Connected,
        WAIT + RECONNECT_MAX,
    );
    connection_hello(&connection, fixture.config.engine_id);
}

/// Discovery announces names and identity, but does not authenticate a client.
#[test]
#[ignore = "requires a multicast-capable network interface for DNS-SD"]
fn discovery_resolves_the_advertised_engine_identity() {
    let fixture = Fixture::configured(true, true);
    let engines = lambda_client::discover(Duration::from_secs(3)).unwrap();
    let engine = engines
        .iter()
        .find(|engine| engine.engine_id == fixture.config.engine_id)
        .expect("the local advertisement must be discovered");
    assert_eq!(engine.name, fixture.config.engine_name);
    assert!(
        engine
            .addresses
            .iter()
            .all(|address| address.port() == fixture.address().port())
    );
}

/// Sends `request` to the server's client list through the hub, as the
/// local UI does, and waits for the answer.
fn clients_request(hub: &Hub, request: ClientsRequest) -> Response {
    let local = hub.attach();
    local
        .send(ClientMessage::Request(
            RequestId(1),
            Request::Host(HostRequest::Clients(request)),
        ))
        .unwrap();
    loop {
        if let Some(EngineMessage::Response(_, answer)) = local.recv_timeout(WAIT).unwrap() {
            return *answer;
        }
    }
}

/// Spec (remote-control.md, "Client access"): a mix client changes only
/// the sends into its bus and its fader; the server answers every other
/// change with `mix-only` and the hub never sees it. A change of its
/// access closes its session, and it connects again with the new access.
#[test]
fn a_mix_client_changes_only_its_mix() {
    use lambda_model::{BusId, BusParam, ChannelId, ParamRef, ParamSet, ParamValue, SendParam};
    let fixture = Fixture::new();
    let (monitor, other) = (BusId::generate(), BusId::generate());
    let mix = Access::Mix(vec![monitor]);
    let Response::PairingCode(offer) =
        clients_request(&fixture.hub, ClientsRequest::Pair(mix.clone()))
    else {
        panic!("a full client gets a code");
    };
    assert_eq!(offer.access, mix);
    let store = FileStore::new(fixture.client_dir());
    let code = offer.code.parse().unwrap();
    let link = RemoteLink::connect(fixture.address(), Some(code), "Drum IEM", &store).unwrap();
    assert_eq!(assert_hello(&link, fixture.config.engine_id), mix);
    let set = |target| {
        Request::Set(vec![ParamSet {
            target,
            value: ParamValue::Number(-6.0),
            ramp: None,
        }])
    };
    let channel = lambda_model::StripRef::Channel(ChannelId::generate());
    let send = |to, param| ParamRef::Send {
        from: channel,
        to,
        param,
    };
    let requests = [
        (set(send(monitor, SendParam::Level)), Response::Done),
        (set(ParamRef::Bus(monitor, BusParam::Fader)), Response::Done),
        (
            set(send(other, SendParam::Level)),
            Response::Failed(Failure::MixOnly),
        ),
        (
            set(send(monitor, SendParam::Tap)),
            Response::Failed(Failure::MixOnly),
        ),
        (
            set(ParamRef::Solo(channel)),
            Response::Failed(Failure::MixOnly),
        ),
        (Request::ClearSolo, Response::Failed(Failure::MixOnly)),
        (
            Request::Show(ShowRequest::Save),
            Response::Failed(Failure::MixOnly),
        ),
    ];
    for (number, (request, answer)) in (0..).zip(requests) {
        link.send(ClientMessage::Request(RequestId(number), request))
            .unwrap();
        assert_eq!(
            link.recv_timeout(WAIT).unwrap(),
            Some(EngineMessage::Response(RequestId(number), Box::new(answer))),
        );
    }
    let Response::Clients(clients) = clients_request(&fixture.hub, ClientsRequest::List) else {
        panic!("the list");
    };
    let [client] = clients.as_slice() else {
        panic!("one paired client");
    };
    assert_eq!((client.name.as_str(), client.sessions), ("Drum IEM", 1));
    let view = ClientsRequest::SetAccess {
        client: client.id,
        access: Access::View,
    };
    assert!(matches!(
        clients_request(&fixture.hub, view),
        Response::Clients(_)
    ));
    let deadline = std::time::Instant::now() + WAIT;
    while link.recv_timeout(Duration::from_millis(50)).is_ok() {
        assert!(std::time::Instant::now() < deadline, "the session closes");
    }
    let link = RemoteLink::connect(fixture.address(), None, "Drum IEM", &store).unwrap();
    assert_eq!(assert_hello(&link, fixture.config.engine_id), Access::View);
}
