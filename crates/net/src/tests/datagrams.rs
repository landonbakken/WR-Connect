//! The host takes no datagrams from a client.

use quinn::{ConnectionError, SendDatagramError, TransportErrorCode};
use tokio::time::timeout;

use super::*;

/// The host says that it takes only one byte, so an honest QUIC sends nothing but an empty
/// datagram. That is enough to show what the host does with one.
#[test]
fn even_an_empty_one_ends_the_connection() {
    let (host, _events) = listen();
    play(async {
        for checked in [false, true] {
            let (_endpoint, connection, _streams) = if checked {
                let (endpoint, (connection, send, receive)) = joined(host.address()).await;
                (endpoint, connection, Some((send, receive)))
            } else {
                let (endpoint, connection) = session(host.address()).await;
                (endpoint, connection, None)
            };
            let refused = connection.send_datagram(vec![1].into());
            assert_eq!(refused, Err(SendDatagramError::TooLarge));
            connection.send_datagram(Vec::new().into()).unwrap();
            let why = timeout(ms(2000), connection.closed()).await.unwrap();
            let ConnectionError::ConnectionClosed(close) = why else {
                panic!("{why}");
            };
            assert_eq!(close.error_code, TransportErrorCode::PROTOCOL_VIOLATION);
            assert_eq!(close.reason, &b"oversized datagram"[..]);
        }
    });
}
