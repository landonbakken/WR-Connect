//! Who gets in, and what the others are told.

use std::sync::Arc;
use std::thread;

use quinn::crypto::rustls::QuicServerConfig;
use quinn::{Connection, ServerConfig};
use rustls::crypto::ring::sign::any_ecdsa_type;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use wr_connect_protocol::handshake::{
    ALPN, FREE_TRIES, PROOF_BYTES, RESULT_OK, RESULT_WRONG_KEY, Refused, Request, Status,
    start_client,
};
use wr_connect_protocol::messages::{Cursor, Input};
use wr_connect_update::VERSION;
use wr_connect_update::state::Failure;
use wr_connect_update::status::{CheckResult, UpdateStatus};

use super::*;
use crate::NotConnected;
use crate::client::connect_as;
use crate::tls::{SERVER_NAME, certificate, client_config, exported, server_config};
use crate::wire::read_bytes;

fn error(result: Result<Connected, NotConnected>) -> NotConnected {
    result.err().expect("it should not connect")
}

#[test]
fn right_key() {
    let (host, mut events) = listen();
    for _ in 0..2 {
        let connected = join(&host);
        wait_connected(&mut events);
        drop(connected);
        let why = wait_disconnected(&mut events);
        assert_eq!(why, "The other computer ended the connection.");
    }
}

#[test]
fn wrong_key_is_refused_and_slowed_down() {
    let (host, mut events) = listen();
    let try_wrong = || error(connect(host.address(), &wrong_key(), Request::TakeOver));
    for _ in 0..FREE_TRIES {
        assert_eq!(try_wrong(), NotConnected::Refused(Refused::WrongKey));
    }
    // The wait after the third is a second, so be quick.
    assert_eq!(try_wrong(), NotConnected::Refused(Refused::TryLater));
    for _ in 0..FREE_TRIES {
        let text = wait_for(&mut events, |event| match event {
            HostEvent::Problem(text) => Some(text),
            HostEvent::Connected => panic!("it got in"),
            _ => None,
        });
        assert_eq!(text, "127.0.0.1 tried to connect with a wrong host key.");
    }
    // The right key never waits.
    let _connected = join(&host);
    wait_connected(&mut events);
}

async fn send_proof(connection: &Connection, proof: &[u8; PROOF_BYTES]) -> u8 {
    let (mut send, mut receive) = connection.open_bi().await.unwrap();
    send.write_all(proof).await.unwrap();
    let [result] = read_bytes(&mut receive).await.unwrap();
    result
}

#[test]
fn replayed_proof() {
    let (host, _events) = listen();
    play(async {
        let (_first, connection) = session(host.address()).await;
        let (proof, _) = start_client(&key(), &exported(&connection).unwrap());
        assert_eq!(send_proof(&connection, &proof).await, RESULT_OK);
        let (_second, connection) = session(host.address()).await;
        assert_eq!(send_proof(&connection, &proof).await, RESULT_WRONG_KEY);
    });
}

/// Somebody in between with their own certificate, who passes on what both sides say.
#[test]
fn relayed_proof() {
    let (host, _events) = listen();
    let real = host.address();
    let (between, address) = {
        let runtime = crate::worker::runtime().unwrap();
        let inside = runtime.enter();
        let between = endpoint(ANY, Some(server_config().unwrap())).unwrap();
        let address = between.local_addr().unwrap();
        drop(inside);
        ((runtime, between), address)
    };
    let client = thread::spawn(move || error(connect(address, &key(), Request::Check)));
    let (runtime, between) = between;
    runtime.block_on(async {
        let victim = between.accept().await.unwrap().await.unwrap();
        let (mut send, mut receive) = victim.accept_bi().await.unwrap();
        let proof = read_bytes(&mut receive).await.unwrap();
        let (_endpoint, connection) = session(real).await;
        assert!(exported(&connection).unwrap() != exported(&victim).unwrap());
        assert_eq!(send_proof(&connection, &proof).await, RESULT_WRONG_KEY);

        // Saying yes anyway, with the client's own proof as the host's.
        send.write_all(&[RESULT_OK]).await.unwrap();
        send.write_all(&proof).await.unwrap();
        victim.closed().await;
    });
    let refused = NotConnected::Refused(Refused::NotTheHost);
    assert_eq!(client.join().unwrap(), refused);
}

/// The client accepts any certificate, but not one that the host has no private key for.
#[test]
fn stolen_certificate() {
    #[derive(Debug)]
    struct Always(Arc<CertifiedKey>);
    impl ResolvesServerCert for Always {
        fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
            Some(self.0.clone())
        }
    }
    let (stolen, _) = certificate().unwrap();
    let (own, key) = certificate().unwrap();
    let connects = |certificate: &CertificateDer<'static>| {
        let signer = any_ecdsa_type(&PrivateKeyDer::from(key.clone_key())).unwrap();
        let shown = CertifiedKey::new(vec![certificate.clone()], signer);
        let mut tls = rustls::ServerConfig::builder_with_provider(crate::tls::provider())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(Always(Arc::new(shown))));
        tls.alpn_protocols = vec![ALPN.to_vec()];
        let crypto = QuicServerConfig::try_from(tls).unwrap();
        let config = ServerConfig::with_crypto(Arc::new(crypto));
        play(async {
            let server = endpoint(ANY, Some(config)).unwrap();
            let address = server.local_addr().unwrap();
            let client = endpoint(ANY, None).unwrap();
            let connecting = client
                .connect_with(client_config().unwrap(), address, SERVER_NAME)
                .unwrap();
            let accept = async { server.accept().await.unwrap().await.is_ok() };
            let (_, connected) = tokio::join!(accept, connecting);
            connected.map(|_| ()).map_err(|error| error.to_string())
        })
    };
    assert_eq!(connects(&own), Ok(()));
    let error = connects(&stolen).unwrap_err();
    assert!(error.contains("BadSignature"), "{error}");
}

/// What a client of the next version is told.
fn ask(host: &Host, request: Request) -> (Option<Status>, String) {
    match error(connect_as(newer(), host.address(), &key(), request)) {
        NotConnected::OtherVersion {
            host,
            answer: Some(answer),
        } => {
            assert!(host == VERSION);
            (answer.status, answer.text)
        }
        other => panic!("{other}"),
    }
}

/// The next event that is about more than the frames.
fn next(events: &mut HostEvents) -> HostEvent {
    wait_for(events, |event| match event {
        HostEvent::Alive | HostEvent::Bitrate { .. } => None,
        event => Some(event),
    })
}

#[test]
fn older_host() {
    let (host, mut events) = listen();
    let (status, text) = ask(&host, Request::Status);
    assert_eq!(status, Some(Status::Fine));
    assert!(text.contains("looking for an update"), "{text}");
    assert_eq!(ask(&host, Request::Check).0, Some(Status::Fine));
    assert!(matches!(next(&mut events), HostEvent::Check));

    let rolled_back = |version, reason: &str| UpdateStatus {
        rolled_back: Some(Failure {
            version,
            reason: reason.into(),
        }),
        ..Default::default()
    };
    host.set_update_status(rolled_back(newer(), "It did not start."));
    let (status, text) = ask(&host, Request::Status);
    assert_eq!(status, Some(Status::Failed));
    assert!(text.ends_with(": It did not start."), "{text}");
    assert_eq!(ask(&host, Request::Retry).0, Some(Status::Fine));
    assert!(matches!(next(&mut events), HostEvent::Retry));

    // An older version that failed says nothing about the client's.
    host.set_update_status(rolled_back(VERSION, ""));
    assert_eq!(ask(&host, Request::Check).0, Some(Status::Fine));
    assert!(matches!(next(&mut events), HostEvent::Check));

    // How the check went. A new request does not hear of the one before.
    for (check, status, words) in [
        (CheckResult::Installing, Status::Fine, "installing"),
        (CheckResult::Nothing, Status::Failed, "no newer release"),
        (
            CheckResult::Failed("No disk.".into()),
            Status::Failed,
            "No disk.",
        ),
    ] {
        host.set_update_status(UpdateStatus {
            rolled_back: None,
            check,
        });
        let (answer, text) = ask(&host, Request::Status);
        assert_eq!(answer, Some(status));
        assert!(text.contains(words), "{text}");
        assert_eq!(ask(&host, Request::Check).0, Some(Status::Fine));
        assert!(matches!(next(&mut events), HostEvent::Check));
    }
}

/// The host is for several people, so nobody is disconnected for somebody else's update.
#[test]
fn an_update_never_ends_a_session() {
    let (host, mut events) = listen();
    let used = join(&host);
    wait_connected(&mut events);
    // An older client does not ask for anything.
    let older = "0.0.1".parse().unwrap();
    let why = error(connect_as(older, host.address(), &key(), Request::TakeOver));
    let host_is_newer = NotConnected::OtherVersion {
        host: VERSION,
        answer: None,
    };
    assert_eq!(why, host_is_newer);
    for request in [Request::Check, Request::Retry, Request::Status] {
        let (status, text) = ask(&host, request);
        assert_eq!(status, Some(Status::InUse));
        assert!(text.contains("updates by itself"), "{text}");
    }
    assert!(matches!(next(&mut events), HostEvent::Check));
    assert!(matches!(next(&mut events), HostEvent::Retry));
    used.client.input(Input::ReleaseAll);
    assert!(matches!(next(&mut events), HostEvent::Input(_)));
    // Whoever has no key learns nothing, whatever the version.
    let wrong = error(connect_as(
        newer(),
        host.address(),
        &wrong_key(),
        Request::Check,
    ));
    assert_eq!(wrong, NotConnected::Refused(Refused::WrongKey));
}

#[test]
fn in_use_and_take_over() {
    let (host, mut events) = listen();
    let mut old = join(&host);
    wait_connected(&mut events);
    let again = error(connect(host.address(), &key(), Request::Check));
    assert_eq!(again, NotConnected::InUse);
    // Whoever has no key learns nothing about that, and cannot take over.
    let wrong = error(connect(host.address(), &wrong_key(), Request::TakeOver));
    assert_eq!(wrong, NotConnected::Refused(Refused::WrongKey));

    // The old one is in the middle of using it.
    host.send_cursor(Cursor::Place(None));
    old.client.input(Input::ReleaseAll);
    let _new = connect(host.address(), &key(), Request::TakeOver).unwrap();
    assert_eq!(wait_ended(&mut old.events), Ended::TakenOver);
    assert!(old.video.wait().is_none());
    let why = wait_disconnected(&mut events);
    assert_eq!(why, "Another computer took over.");
    wait_connected(&mut events);
}
