//! How both sides set up QUIC and TLS. The cryptography is fixed by
//! [`wr_connect_protocol::handshake`], and so is what may be said about the PC: nothing.

use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::Duration;

use quinn::crypto::rustls::{QuicClientConfig, QuicServerConfig};
use quinn::{
    ClientConfig, Connection, Endpoint, EndpointConfig, IdleTimeout, ServerConfig, TokioRuntime,
    TransportConfig, VarInt,
};
use rcgen::{CertificateParams, KeyPair, PKCS_ECDSA_P256_SHA256};
use rustls::client::Resumption;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms, ring, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::version::TLS13;
use rustls::{DigitallySignedStruct, Error, PeerIncompatible, SignatureScheme};
use socket2::{Domain, Protocol, Socket, Type};

use crate::clipboard::UplinkFactory;
use crate::rate;
use wr_connect_protocol::handshake::{ALPN, EXPORTED_BYTES, EXPORTER_LABEL};

/// Not sent, but the interface needs one. It also goes into the certificate.
pub const SERVER_NAME: &str = "wr-connect";
/// A connection that is silent for this long is over. During a session the host sends something
/// 10 times a second.
const SILENT_FOR: Duration = Duration::from_secs(10);
/// The largest packet that fits in Tailscale's 1280 bytes with IPv6 headers.
const PACKET: u16 = 1232;
/// The usual 64 KiB overflow when a keyframe arrives. Linux may allow less than this.
const SOCKET_BUFFER: usize = 4 * 1024 * 1024;
/// The most that a client may have on its way to the host on one stream. Its messages are all small.
const CLIENT_WINDOW: u32 = 128 * 1024;
/// The most that the client has on its way without an answer, besides what it copied. Beyond this
/// input waits in its queue, where a newer mouse move replaces an older one.
pub const CLIENT_UNANSWERED: u64 = 4 * 1024;
/// How much sound may wait in QUIC on the host, with 32 bytes that it counts for each packet: about
/// 40 ms, or twice that on a slow connection. After that the oldest is thrown away.
const SOUND_WAITS: usize = 1000;
/// How much may wait for the client to look. It does so all the time.
const SOUND_ARRIVES: usize = 16 * 1024;

#[expect(
    deprecated,
    reason = "it lacks post-quantum keys, but the handshake is fixed and needs none"
)]
pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(CryptoProvider {
        cipher_suites: vec![ring::cipher_suite::TLS13_AES_128_GCM_SHA256],
        kx_groups: vec![ring::kx_group::X25519],
        ..ring::default_provider()
    })
}

/// `send_fairness` stays on. Without it a stream that has begun is finished before all others, whatever
/// its priority, and the pointer waits for a whole picture.
fn transport() -> TransportConfig {
    let mut transport = TransportConfig::default();
    transport
        // An outage does not mean that the network has become slow.
        .persistent_congestion_threshold(100)
        .initial_mtu(PACKET)
        .mtu_discovery_config(None)
        .max_idle_timeout(IdleTimeout::try_from(SILENT_FOR).ok())
        .max_concurrent_uni_streams(0u32.into());
    transport
}

/// A new one with its private key, of the kind that every version accepts.
pub fn certificate() -> Result<(CertificateDer<'static>, PrivatePkcs8KeyDer<'static>), rcgen::Error>
{
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
    let certificate = CertificateParams::new([SERVER_NAME.to_owned()])?.self_signed(&key)?;
    Ok((certificate.der().clone(), key.serialize_der().into()))
}

/// With a new certificate, which nobody checks: the host key proves who the host is.
pub fn server_config() -> Result<ServerConfig, String> {
    let (certificate, key) =
        certificate().map_err(|e| format!("The certificate could not be made: {e}."))?;
    let mut tls = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&TLS13])
        .map_err(explain_setup)?
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key.into())
        .map_err(explain_setup)?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    tls.send_tls13_tickets = 0;

    let mut transport = transport();
    transport
        .congestion_controller_factory(Arc::new(rate::Factory))
        .max_concurrent_bidi_streams(1u32.into())
        .stream_receive_window(CLIENT_WINDOW.into())
        // Enough for all three, so that one that nobody reads for now cannot stop the input.
        .receive_window((3 * CLIENT_WINDOW).into())
        // QUIC sends none if it takes none. quinn-proto counts each datagram as its length and 32
        // bytes more against this, so every one is too big and ends the connection, even an empty
        // one. `tests/datagrams.rs` checks that.
        .datagram_receive_buffer_size(Some(1))
        .datagram_send_buffer_size(SOUND_WAITS);
    let crypto = QuicServerConfig::try_from(tls).map_err(explain_setup)?;
    let mut config = ServerConfig::with_crypto(Arc::new(crypto));
    config
        .migration(false)
        .transport_config(Arc::new(transport));
    Ok(config)
}

pub fn client_config() -> Result<ClientConfig, String> {
    let provider = provider();
    let verifier = AnyCertificate(provider.signature_verification_algorithms);
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])
        .map_err(explain_setup)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    tls.resumption = Resumption::disabled();
    tls.enable_sni = false;

    let mut transport = transport();
    transport
        .congestion_controller_factory(Arc::new(UplinkFactory))
        .max_concurrent_bidi_streams(0u32.into())
        .send_window(CLIENT_UNANSWERED)
        .datagram_receive_buffer_size(Some(SOUND_ARRIVES));
    let crypto = QuicClientConfig::try_from(tls).map_err(explain_setup)?;
    let mut config = ClientConfig::new(Arc::new(crypto));
    config.transport_config(Arc::new(transport));
    Ok(config)
}

fn explain_setup(error: impl std::fmt::Display) -> String {
    format!("The encryption could not be set up: {error}.")
}

/// Call it inside the runtime.
pub fn endpoint(address: SocketAddr, server: Option<ServerConfig>) -> io::Result<Endpoint> {
    let mut config = EndpointConfig::default();
    config.supported_versions(vec![1]);
    Endpoint::new(config, server, socket(address)?, Arc::new(TokioRuntime))
}

pub fn socket(address: SocketAddr) -> io::Result<UdpSocket> {
    let socket = Socket::new(
        Domain::for_address(address),
        Type::DGRAM,
        Some(Protocol::UDP),
    )?;
    socket.set_recv_buffer_size(SOCKET_BUFFER)?;
    socket.set_send_buffer_size(SOCKET_BUFFER)?;
    socket.bind(&address.into())?;
    Ok(socket.into())
}

/// What the proofs are made over: different for every TLS session, and the same on both sides.
pub fn exported(connection: &Connection) -> Result<[u8; EXPORTED_BYTES], String> {
    let mut exported = [0; EXPORTED_BYTES];
    connection
        .export_keying_material(&mut exported, EXPORTER_LABEL, b"")
        .map_err(|_| "The encryption gave nothing to check the key with.".to_owned())?;
    Ok(exported)
}

/// The certificate can be anyone's, but the other side must have its private key. Otherwise
/// somebody could take part in the TLS session without anyone noticing.
#[derive(Debug)]
struct AnyCertificate(WebPkiSupportedAlgorithms);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _certificate: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _certificate: &CertificateDer<'_>,
        _signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        Err(PeerIncompatible::Tls12NotOffered.into())
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        verify_tls13_signature(message, certificate, signature, &self.0)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ECDSA_NISTP256_SHA256]
    }
}

/// How many one-way streams the other side may open. Zero until both checks have passed.
pub fn allow_streams(connection: &Connection, count: u32) {
    connection.set_max_concurrent_uni_streams(VarInt::from_u32(count));
}
