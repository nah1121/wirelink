use crate::error::{Result, WireLinkError};
use rcgen::{generate_simple_self_signed, CertifiedKey};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{ClientConfig, DistinguishedName, ServerConfig};
use sha2::{Digest, Sha256};
use std::fs;
use std::sync::Arc;

/// Answers "is this certificate fingerprint one of my paired peers?" using the live config,
/// so a peer paired while the server is running is accepted without a restart.
pub type TrustFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// The cryptography used everywhere. rustls marks `ring` as deprecated only because it has no
/// post-quantum key exchange; the alternative needs a C toolchain on every build machine.
#[allow(deprecated)]
pub fn provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

pub const PIN_MISMATCH: &str = "TLS fingerprint mismatch";

/// Application protocol name that asks the server for the pairing exchange instead of a transfer.
pub const PAIRING_ALPN: &[u8] = b"wirelink-pair/1";

/// Create or replace a file only this user can read.
fn write_private(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
        f.write_all(data)?;
        f.sync_all()
    }
    #[cfg(not(unix))]
    crate::config::write_atomic(path, data)
}

#[derive(Clone)]
pub struct DeviceIdentity {
    pub cert_der: Vec<u8>,
    pub key_der: Vec<u8>,
    pub fingerprint_sha256: String,
}

impl DeviceIdentity {
    /// Load this computer's identity, creating it on first use. A damaged identity is an error
    /// and never replaced silently: a new one would break every pairing.
    pub fn load_or_generate(dir: &std::path::Path) -> Result<Self> {
        fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        }
        let cert_path = dir.join("device.cert.der");
        let key_path = dir.join("device.key.der");
        let me = if cert_path.exists() && key_path.exists() {
            let key_der = fs::read(&key_path)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600));
            }
            Self::from_parts(fs::read(&cert_path)?, key_der)
        } else {
            let me = Self::generate()?;
            write_private(&key_path, &me.key_der)?;
            write_private(&cert_path, &me.cert_der)?;
            me
        };
        me.build_server_config(Arc::new(|_| false))
            .map_err(|_| WireLinkError::Tls("This computer's identity files are damaged.".into()))?;
        Ok(me)
    }

    fn from_parts(cert_der: Vec<u8>, key_der: Vec<u8>) -> Self {
        Self { fingerprint_sha256: sha256_hex(&cert_der), cert_der, key_der }
    }

    pub fn generate() -> Result<Self> {
        let CertifiedKey { cert, key_pair } = generate_simple_self_signed(vec!["wirelink.local".to_string()])
            .map_err(|e| WireLinkError::Tls(e.to_string()))?;
        Ok(Self::from_parts(cert.der().to_vec(), key_pair.serialize_der()))
    }

    /// Server config that **requires** a client certificate and accepts only fingerprints that
    /// `is_trusted` approves (mutual TLS). An unpaired host cannot complete the handshake, so it
    /// can never reach browse, mkdir, push or pull.
    pub fn build_server_config(&self, is_trusted: TrustFn) -> Result<Arc<ServerConfig>> {
        let cert = CertificateDer::from(self.cert_der.clone());
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key_der.clone()));
        let mut cfg = ServerConfig::builder_with_provider(Arc::new(provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| WireLinkError::Tls(e.to_string()))?
            .with_client_cert_verifier(Arc::new(TrustedClientVerifier { is_trusted }))
            .with_single_cert(vec![cert], key)
            .map_err(|e| WireLinkError::Tls(e.to_string()))?;
        // A resumed session would skip the certificate check, so a removed computer could return.
        cfg.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
        cfg.send_tls13_tickets = 0;
        Ok(Arc::new(cfg))
    }

    /// For the pairing exchange only: any client certificate is allowed, because the point is to get
    /// to know it. This config never reaches the file-transfer code.
    pub fn build_pairing_server_config(&self) -> Result<Arc<ServerConfig>> {
        let mut cfg = (*self.build_server_config(Arc::new(|_| true))?).clone();
        cfg.alpn_protocols = vec![PAIRING_ALPN.to_vec()];
        Ok(Arc::new(cfg))
    }

    pub fn build_pairing_client_config(&self, expected_sha256_hex: &str) -> Result<Arc<ClientConfig>> {
        let mut cfg = (*Self::build_client_config_with(self, expected_sha256_hex)?).clone();
        cfg.alpn_protocols = vec![PAIRING_ALPN.to_vec()];
        Ok(Arc::new(cfg))
    }

    /// TLS 1.3 client config that accepts only the pinned certificate and presents our own.
    pub fn build_client_config_with(
        me: &DeviceIdentity,
        expected_sha256_hex: &str,
    ) -> Result<Arc<ClientConfig>> {
        let verifier = Arc::new(PinnedCertVerifier {
            expected_sha256_hex: expected_sha256_hex.to_lowercase(),
        });
        let cert = CertificateDer::from(me.cert_der.clone());
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(me.key_der.clone()));
        let mut cfg = ClientConfig::builder_with_provider(Arc::new(provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|e| WireLinkError::Tls(e.to_string()))?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_client_auth_cert(vec![cert], key)
            .map_err(|e| WireLinkError::Tls(e.to_string()))?;
        cfg.resumption = rustls::client::Resumption::disabled();
        Ok(Arc::new(cfg))
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

struct TrustedClientVerifier {
    is_trusted: TrustFn,
}

impl std::fmt::Debug for TrustedClientVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TrustedClientVerifier")
    }
}

impl ClientCertVerifier for TrustedClientVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: rustls::pki_types::UnixTime,
    ) -> std::result::Result<ClientCertVerified, rustls::Error> {
        let fp = sha256_hex(end_entity.as_ref());
        if (self.is_trusted)(&fp) {
            Ok(ClientCertVerified::assertion())
        } else {
            log::warn!("Rejected client with unpaired certificate {}", &fp[..16]);
            // Surfaces to the peer as the TLS alert "UnknownCA".
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer,
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 is not supported".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[derive(Debug)]
struct PinnedCertVerifier {
    expected_sha256_hex: String,
}

impl rustls::client::danger::ServerCertVerifier for PinnedCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> std::result::Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        let actual = sha256_hex(end_entity.as_ref());
        if actual == self.expected_sha256_hex {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(format!(
                "{PIN_MISMATCH}: expected {}, got {}",
                self.expected_sha256_hex, actual
            )))
        }
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.2 is not supported".into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::ServerName;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_rustls::{TlsAcceptor, TlsConnector};

    fn identity() -> DeviceIdentity {
        DeviceIdentity::generate().unwrap()
    }

    /// Start a one-shot echo server that trusts only `trusted_fp`. Returns its address and a
    /// handle that resolves to whether the server-side handshake succeeded.
    async fn start_server(
        server: &DeviceIdentity,
        trusted_fp: String,
    ) -> (std::net::SocketAddr, tokio::task::JoinHandle<bool>) {
        let _ = provider().install_default();
        let cfg = server
            .build_server_config(Arc::new(move |fp: &str| fp == trusted_fp))
            .unwrap();
        let acceptor = TlsAcceptor::from(cfg);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            match acceptor.accept(tcp).await {
                Ok(mut tls) => {
                    let mut b = [0u8; 1];
                    if tls.read_exact(&mut b).await.is_ok() {
                        let _ = tls.write_all(&b).await;
                        let _ = tls.flush().await;
                    }
                    true
                }
                Err(_) => false,
            }
        });
        (addr, handle)
    }

    async fn round_trip(addr: std::net::SocketAddr, cfg: Arc<ClientConfig>) -> bool {
        let tcp = TcpStream::connect(addr).await.unwrap();
        let name = ServerName::try_from("wirelink.local".to_string()).unwrap();
        let Ok(mut tls) = TlsConnector::from(cfg).connect(name, tcp).await else {
            return false;
        };
        // With TLS 1.3 the client finishes its handshake before the server has judged the client
        // certificate, so the rejection can only show up on the first read.
        if tls.write_all(&[7]).await.is_err() {
            return false;
        }
        let _ = tls.flush().await;
        let mut b = [0u8; 1];
        matches!(tls.read_exact(&mut b).await, Ok(_)) && b[0] == 7
    }

    #[tokio::test]
    async fn paired_client_is_accepted() {
        let (server, client) = (identity(), identity());
        let (addr, srv) = start_server(&server, client.fingerprint_sha256.clone()).await;
        let cfg = DeviceIdentity::build_client_config_with(&client, &server.fingerprint_sha256).unwrap();
        assert!(round_trip(addr, cfg).await, "a paired client must complete a request");
        assert!(srv.await.unwrap());
    }

    #[tokio::test]
    async fn unpaired_client_is_rejected() {
        let (server, paired, stranger) = (identity(), identity(), identity());
        let (addr, srv) = start_server(&server, paired.fingerprint_sha256.clone()).await;
        let cfg = DeviceIdentity::build_client_config_with(&stranger, &server.fingerprint_sha256).unwrap();
        assert!(!round_trip(addr, cfg).await, "an unpaired client must not get a response");
        assert!(!srv.await.unwrap(), "server handshake must fail for an unpaired certificate");
    }

    #[tokio::test]
    async fn client_without_certificate_is_rejected() {
        let (server, paired) = (identity(), identity());
        let (addr, srv) = start_server(&server, paired.fingerprint_sha256.clone()).await;
        let no_cert = Arc::new(
            ClientConfig::builder_with_provider(Arc::new(provider()))
                .with_safe_default_protocol_versions()
                .unwrap()
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(PinnedCertVerifier {
                    expected_sha256_hex: server.fingerprint_sha256.clone(),
                }))
                .with_no_client_auth(),
        );
        assert!(!round_trip(addr, no_cert).await, "anonymous clients must be refused");
        assert!(!srv.await.unwrap());
    }

    #[tokio::test]
    async fn client_still_rejects_wrong_server_certificate() {
        let (server, client, impostor) = (identity(), identity(), identity());
        let (addr, _srv) = start_server(&server, client.fingerprint_sha256.clone()).await;
        // Pin the impostor's fingerprint: the real server must fail the client's pin check.
        let cfg = DeviceIdentity::build_client_config_with(&client, &impostor.fingerprint_sha256).unwrap();
        assert!(!round_trip(addr, cfg).await);
    }
}
