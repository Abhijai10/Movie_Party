//! The friend exchange channel: one signed request, one signed answer.
//!
//! Friendship acknowledgement is not part of a party. It happens when neither
//! device is hosting, so it gets its own QUIC endpoint on the private network at
//! [`EXCHANGE_PORT`], rather than borrowing a room that would have to exist.
//!
//! Shape of a conversation:
//!
//! 1. The recipient dials the issuer's Tailscale address and opens one
//!    bidirectional stream.
//! 2. It writes one length-prefixed frame (a [`FriendAcceptance`]) and finishes.
//! 3. The issuer writes back one length-prefixed frame (a
//!    [`FriendAcknowledgement`]) or closes without answering.
//!
//! Four limits are deliberate: one exchange per connection, a 16 KiB frame cap
//! in both directions, a whole-conversation deadline, and a small fixed number
//! of concurrent connections. A stranger who knows the address can therefore cost
//! us at most four short-lived sockets, and the handler still has to verify a
//! signature over a nonce before anything is written.
//!
//! Transport authenticity is **not** this layer's job. The TLS certificate is
//! self-signed and freshly generated, so the client accepts any certificate and
//! trusts only a response signed by the ed25519 key inside the signed invitation
//! ([`crate::friends::exchange`]). A relay can pass bytes along; it cannot invent
//! an acknowledgement, and the signature check rejects the attempt.
//!
//! ## Why a permissive certificate policy is acceptable here
//!
//! This is a deliberate, documented alternative to authenticated TLS, and it is
//! only safe together with the controls listed with it:
//!
//! - **Endpoint authentication moves to the tailnet.** The exchange runs over
//!   Tailscale, whose WireGuard layer authenticates the peer node before any
//!   application byte is read; permissive TLS sits *inside* an already
//!   authenticated, encrypted tunnel. On a hostile link an on-path attacker could
//!   read or drop frames but still cannot forge either frame.
//! - **Application-layer authentication is the trust decision.** The acceptance
//!   is signed by the acceptor's device key and names the invitation nonce and
//!   the issuer device; the acknowledgement is signed by the issuer's device key
//!   and names the acceptor device. Both are verified against the key the
//!   invitation pinned, so the certificate proves nothing that matters and the
//!   signature proves everything that does.
//! - **Confidentiality against passive observers** comes from the same TLS
//!   session; an active attacker who terminates it sees the frames, which carry
//!   only device ids, public keys and peer names — data the tailnet already
//!   knows — and can do nothing with them.
//! - **Replay has a bounded window.** A nonce is one-shot: the first verified
//!   answer settles it ([`crate::storage::sqlite::RecipientAck`]), a repeat is
//!   idempotent at best, and expiry is enforced on both sides.
//!
//! Anything that needs the certificate to mean something — a protocol version
//! that has no signed envelope — must change [`FRIEND_ALPN`] and carry a version
//! marker instead of reusing this one.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use quinn::{
    crypto::rustls::{QuicClientConfig, QuicServerConfig},
    ClientConfig, Endpoint, ServerConfig,
};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};

use crate::friends::exchange::{EXCHANGE_PORT, MAX_EXCHANGE_BYTES};
use crate::network::quic::{ensure_crypto_provider, installed_signature_algorithms};

pub const FRIEND_ALPN: &[&[u8]] = &[b"movieparty-friend/1"];
/// One conversation, whole. A friend acceptance is two small frames on a LAN-like
/// link; five seconds is generous and short enough that a person is still waiting.
pub const EXCHANGE_DEADLINE: Duration = Duration::from_secs(5);
/// Concurrent inbound conversations. An answer is a database read plus a
/// signature; anything more than a handful at once is not a friend.
const MAX_CONCURRENT: usize = 4;

#[derive(Debug, thiserror::Error)]
pub enum FriendChannelError {
    #[error("MP-FRIEND-015 the sender's device could not be reached")]
    Unreachable,
    #[error("MP-FRIEND-017 the friend exchange message is malformed")]
    Malformed,
    #[error("MP-FRIEND-017 the friend exchange message is too large")]
    TooLarge,
    #[error("MP-FRIEND-017 the friend exchange listener could not start: {0}")]
    Bind(String),
    #[error("MP-FRIEND-017 the friend exchange listener stopped: {0}")]
    Transport(String),
}

/// What the runtime does with one inbound acceptance. It returns the serialised
/// acknowledgement to send, or `None` to close the stream without answering — a
/// malformed or unsigned request never gets a reply that could be mistaken for a
/// decision.
pub trait ExchangeHandler: Send + Sync + 'static {
    fn handle_acceptance(&self, frame: &str, peer: SocketAddr) -> Option<String>;
}

/// A running listener. Dropping it closes the endpoint and stops accepting.
pub struct FriendExchangeServer {
    endpoint: Endpoint,
    local_addr: SocketAddr,
    active: Arc<AtomicUsize>,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    admission: Arc<std::sync::Mutex<()>>,
    task: tokio::task::JoinHandle<()>,
}

impl FriendExchangeServer {
    /// Bind and start accepting. `bind` is normally the Tailscale address, so the
    /// port is never exposed on an untrusted interface.
    pub async fn bind(
        bind: SocketAddr,
        handler: Arc<dyn ExchangeHandler>,
    ) -> Result<Self, FriendChannelError> {
        let (server_config, _certificate) =
            server_config().map_err(|error| FriendChannelError::Bind(error.to_string()))?;
        let endpoint = Endpoint::server(server_config, bind)
            .map_err(|error| FriendChannelError::Bind(error.to_string()))?;
        let local_addr = endpoint
            .local_addr()
            .map_err(|error| FriendChannelError::Bind(error.to_string()))?;
        let active = Arc::new(AtomicUsize::new(0));
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let admission = Arc::new(std::sync::Mutex::new(()));
        let task = tokio::spawn(accept_loop(
            endpoint.clone(),
            handler,
            active.clone(),
            cancel.clone(),
            admission.clone(),
        ));
        Ok(Self {
            endpoint,
            local_addr,
            active,
            cancel,
            admission,
            task,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    #[cfg(test)]
    pub(crate) fn fail_accept_loop_for_test(&self) {
        self.task.abort();
    }

    pub(crate) fn running(&self) -> bool {
        !self.task.is_finished() && !self.cancel.load(Ordering::Acquire)
    }

    /// Conversations in flight, for the diagnostics surface.
    pub fn active(&self) -> usize {
        self.active.load(Ordering::Relaxed)
    }

    pub fn shutdown(self) {
        let _gate = self.admission.lock().unwrap_or_else(|e| e.into_inner());
        self.cancel.store(true, Ordering::Release);
        self.endpoint.close(0u32.into(), b"shutdown");
        self.task.abort();
    }
}

impl Drop for FriendExchangeServer {
    fn drop(&mut self) {
        let _gate = self.admission.lock().unwrap_or_else(|e| e.into_inner());
        self.cancel.store(true, Ordering::Release);
        self.endpoint.close(0u32.into(), b"shutdown");
        self.task.abort();
    }
}

async fn accept_loop(
    endpoint: Endpoint,
    handler: Arc<dyn ExchangeHandler>,
    active: Arc<AtomicUsize>,
    cancel: Arc<std::sync::atomic::AtomicBool>,
    admission: Arc<std::sync::Mutex<()>>,
) {
    while !cancel.load(Ordering::Relaxed) {
        let Some(incoming) = endpoint.accept().await else {
            return;
        };
        if active.fetch_add(1, Ordering::SeqCst) >= MAX_CONCURRENT {
            // Refusing is the bound: drop the handshake rather than queue it.
            active.fetch_sub(1, Ordering::SeqCst);
            drop(incoming);
            continue;
        }
        let handler = handler.clone();
        let active = active.clone();
        let cancel = cancel.clone();
        let admission = admission.clone();
        tokio::spawn(async move {
            let peer = incoming
                .remote_address()
                .to_string()
                .parse()
                .unwrap_or_else(|_| SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)));
            let outcome = tokio::time::timeout(
                EXCHANGE_DEADLINE,
                serve_connection(incoming, &*handler, &cancel, &admission),
            )
            .await;
            if let Ok(Err(error)) = outcome {
                tracing::debug!(error = %error, peer = %peer, "friend exchange refused");
            }
            active.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

async fn serve_connection(
    incoming: quinn::Incoming,
    handler: &dyn ExchangeHandler,
    cancel: &std::sync::atomic::AtomicBool,
    admission: &std::sync::Mutex<()>,
) -> Result<(), FriendChannelError> {
    let connection = incoming
        .await
        .map_err(|error| FriendChannelError::Transport(error.to_string()))?;
    let (mut send, mut recv) = connection
        .accept_bi()
        .await
        .map_err(|error| FriendChannelError::Transport(error.to_string()))?;
    let request = read_frame(&mut recv).await?;
    let request = String::from_utf8(request).map_err(|_| FriendChannelError::Malformed)?;
    let peer = connection.remote_address();
    let response = {
        let _gate = admission.lock().unwrap_or_else(|e| e.into_inner());
        if cancel.load(Ordering::Acquire) {
            return Ok(());
        }
        handler.handle_acceptance(&request, peer)
    };
    if let Some(response) = response {
        write_frame(&mut send, response.as_bytes()).await?;
    }
    let _ = send.finish();
    // Dropping the connection the moment `finish` returns can abort data that has
    // not reached the peer yet, so the answer never arrives. Wait for the peer to
    // close (it drops its endpoint after reading), with a short bound of its own.
    let _ = tokio::time::timeout(Duration::from_millis(750), connection.closed()).await;
    Ok(())
}

/// Dial `address`, send one frame, and return the answer.
///
/// Both the read and the whole conversation are bounded: a peer that accepts a
/// connection and then says nothing must not hold the caller's task open.
pub async fn exchange(
    address: SocketAddr,
    frame: &str,
    deadline: Duration,
) -> Result<String, FriendChannelError> {
    let exchange = async {
        let endpoint = client_endpoint()?;
        let connection = endpoint
            .connect(address, "movieparty-friend")
            .map_err(|_| FriendChannelError::Unreachable)?
            .await
            .map_err(|_| FriendChannelError::Unreachable)?;
        let (mut send, mut recv) = connection
            .open_bi()
            .await
            .map_err(|error| FriendChannelError::Transport(error.to_string()))?;
        write_frame(&mut send, frame.as_bytes()).await?;
        let _ = send.finish();
        let response = read_frame(&mut recv).await?;
        String::from_utf8(response).map_err(|_| FriendChannelError::Malformed)
    };
    tokio::time::timeout(deadline, exchange)
        .await
        .map_err(|_| FriendChannelError::Unreachable)?
}

async fn read_frame(recv: &mut quinn::RecvStream) -> Result<Vec<u8>, FriendChannelError> {
    let mut header = [0u8; 4];
    recv.read_exact(&mut header)
        .await
        .map_err(|_| FriendChannelError::Malformed)?;
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 || length > MAX_EXCHANGE_BYTES {
        return Err(FriendChannelError::TooLarge);
    }
    // Read exactly the advertised length, one chunk at a time, so a peer cannot
    // hand us a short frame and an unbounded stream in one go.
    let mut body = Vec::with_capacity(length);
    while body.len() < length {
        let chunk = recv
            .read_chunk(length - body.len(), true)
            .await
            .map_err(|_| FriendChannelError::Malformed)?;
        let Some(chunk) = chunk else {
            return Err(FriendChannelError::Malformed);
        };
        body.extend_from_slice(&chunk.bytes);
    }
    Ok(body)
}

async fn write_frame(send: &mut quinn::SendStream, body: &[u8]) -> Result<(), FriendChannelError> {
    if body.len() > MAX_EXCHANGE_BYTES {
        return Err(FriendChannelError::TooLarge);
    }
    let mut framed = Vec::with_capacity(4 + body.len());
    framed.extend_from_slice(&(body.len() as u32).to_be_bytes());
    framed.extend_from_slice(body);
    send.write_all(&framed)
        .await
        .map_err(|error| FriendChannelError::Transport(error.to_string()))
}

fn server_config() -> Result<(ServerConfig, CertificateDer<'static>), FriendChannelError> {
    ensure_crypto_provider();
    let certificate = rcgen::generate_simple_self_signed(vec!["movieparty-friend".into()])
        .map_err(|error| FriendChannelError::Bind(error.to_string()))?;
    let certificate_der = CertificateDer::from(certificate.cert);
    let key = PrivatePkcs8KeyDer::from(certificate.signing_key.serialize_der());
    let mut crypto = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![certificate_der.clone()], key.into())
        .map_err(|error| FriendChannelError::Bind(error.to_string()))?;
    crypto.alpn_protocols = FRIEND_ALPN.iter().map(|value| value.to_vec()).collect();
    let crypto = QuicServerConfig::try_from(crypto)
        .map_err(|error| FriendChannelError::Bind(error.to_string()))?;
    Ok((ServerConfig::with_crypto(Arc::new(crypto)), certificate_der))
}

fn client_endpoint() -> Result<Endpoint, FriendChannelError> {
    ensure_crypto_provider();
    let mut crypto = rustls::ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyServerCertificate {
            signature_algorithms: installed_signature_algorithms(),
        }))
        .with_no_client_auth();
    crypto.alpn_protocols = FRIEND_ALPN.iter().map(|value| value.to_vec()).collect();
    let crypto = QuicClientConfig::try_from(crypto)
        .map_err(|error| FriendChannelError::Transport(error.to_string()))?;
    let client_config = ClientConfig::new(Arc::new(crypto));
    let mut endpoint = Endpoint::client(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)))
        .map_err(|error| FriendChannelError::Transport(error.to_string()))?;
    endpoint.set_default_client_config(client_config);
    Ok(endpoint)
}

/// Accepts any certificate, on purpose: the certificate carries no identity here,
/// the signed acknowledgement does. TLS still proves key possession for the
/// presented certificate, so the connection is encrypted to a real counterparty —
/// just not a *named* one until the signature check passes.
struct AnyServerCertificate {
    signature_algorithms: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl std::fmt::Debug for AnyServerCertificate {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("AnyServerCertificate")
    }
}

impl rustls::client::danger::ServerCertVerifier for AnyServerCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.signature_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.signature_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.signature_algorithms.supported_schemes()
    }
}

/// The port the listener must use. Kept next to the ALPN so the two cannot drift.
pub fn exchange_bind_addr(host: Ipv4Addr) -> SocketAddr {
    SocketAddr::from((host, EXCHANGE_PORT))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct Echo(Arc<AtomicUsize>);

    impl ExchangeHandler for Echo {
        fn handle_acceptance(&self, frame: &str, _peer: SocketAddr) -> Option<String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            if frame.contains("invalid") {
                None
            } else {
                Some(frame.replace("accept", "ack"))
            }
        }
    }

    #[tokio::test]
    async fn a_signed_frame_round_trips_and_an_empty_answer_is_a_refusal() {
        let calls = Arc::new(AtomicUsize::new(0));
        let server = FriendExchangeServer::bind(
            SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            Arc::new(Echo(calls.clone())),
        )
        .await
        .expect("listener starts");
        let address = server.local_addr();

        let answer = exchange(address, "{\"kind\":\"accept\"}", EXCHANGE_DEADLINE)
            .await
            .expect("answered");
        assert_eq!(answer, "{\"kind\":\"ack\"}");

        assert_eq!(
            exchange(address, "{\"kind\":\"invalid\"}", EXCHANGE_DEADLINE)
                .await
                .unwrap_err()
                .to_string(),
            "MP-FRIEND-017 the friend exchange message is malformed"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // Nothing is listening on this port any more.
        server.shutdown();
        assert_eq!(
            exchange(address, "{}", Duration::from_millis(300))
                .await
                .unwrap_err()
                .to_string(),
            "MP-FRIEND-015 the sender's device could not be reached"
        );
    }

    #[tokio::test]
    async fn an_oversized_frame_is_refused_before_it_is_read() {
        let server = FriendExchangeServer::bind(
            SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            Arc::new(Echo(Arc::new(AtomicUsize::new(0)))),
        )
        .await
        .expect("listener starts");
        let oversized = "x".repeat(MAX_EXCHANGE_BYTES + 1);
        assert_eq!(
            exchange(server.local_addr(), &oversized, EXCHANGE_DEADLINE)
                .await
                .unwrap_err()
                .to_string(),
            "MP-FRIEND-017 the friend exchange message is too large"
        );
    }
}
