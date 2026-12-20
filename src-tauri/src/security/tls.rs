use crate::config::AppConfig;
use crate::error::{Result, WireLinkError};
use rcgen::{generate_simple_self_signed, CertifiedKey};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{ClientConfig, DistinguishedName, ServerConfig};
use sha2::{Digest, Sha256};
use std::fs;
use std::sync::{Arc, OnceLock};

/// Answers "is this certificate fingerprint one of my paired peers?" using the live config,
/// so a peer paired while the server is running is accepted without a restart.
pub type TrustFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// This device's identity, set once at startup so every outgoing connection can present
/// its client certificate to the peer's server.
static LOCAL_IDENTITY: OnceLock<DeviceIdentity> = OnceLock::new();

pub fn set_local_identity(identity: DeviceIdentity) {
    let _ = LOCAL_IDENTITY.set(identity);
}

#[derive(Clone)]
pub struct DeviceIdentity {
    pub cert_der: Vec<u8>,
    pub key_der: Vec<u8>,
    pub fingerprint_sha256: String,
}

impl DeviceIdentity {
    pub fn load_or_generate(device_name: &str) -> Result<Self> {
        let dir = AppConfig::config_dir();
        fs::create_dir_all(&dir)?;
        let cert_path = dir.join("device.cert.der");
        let key_path = dir.join("device.key.der");

        let (cert_der, key_der) = if cert_path.exists() && key_path.exists() {
            (fs::read(&cert_path)?, fs::read(&key_path)?)
        } else {
            let subject_alt_names = vec![
                "wirelink.local".to_string(),
                device_name.replace(' ', "-"),
            ];
            let CertifiedKey { cert, key_pair } =
                generate_simple_self_signed(subject_alt_names)
                    .map_err(|e| WireLinkError::Tls(e.to_string()))?;
            let c = cert.der().to_vec();
            let k = key_pair.serialize_der();
            fs::write(&cert_path, &c)?;
            fs::write(&key_path, &k)?;
            (c, k)
        };

        let fingerprint_sha256 = sha256_hex(&cert_der);
        Ok(Self {
            cert_der,
            key_der,
            fingerprint_sha256,
        })
    }

    /// Server config that **requires** a client certificate and accepts only fingerprints that
    /// `is_trusted` approves (mutual TLS). An unpaired host cannot complete the handshake, so it
    /// can never reach browse, mkdir, push or pull.
    pub fn build_server_config(&self, is_trusted: TrustFn) -> Result<Arc<ServerConfig>> {
        let cert = CertificateDer::from(self.cert_der.clone());
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key_der.clone()));
        let cfg = ServerConfig::builder()
            .with_client_cert_verifier(Arc::new(TrustedClientVerifier { is_trusted }))
            .with_single_cert(vec![cert], key)
            .map_err(|e| WireLinkError::Tls(e.to_string()))?;
        Ok(Arc::new(cfg))
    }

    /// Build a TLS 1.3 client config that enforces certificate fingerprint pinning (TOFU)
    /// and presents this device's own certificate for the peer's mutual-TLS check.
    pub fn build_pinned_client_config(expected_sha256_hex: &str) -> Result<Arc<ClientConfig>> {
        let me = LOCAL_IDENTITY
            .get()
            .ok_or_else(|| WireLinkError::Tls("Local device identity is not initialised".into()))?;
        Self::build_client_config_with(me, expected_sha256_hex)
    }

    pub fn build_client_config_with(
        me: &DeviceIdentity,
        expected_sha256_hex: &str,
    ) -> Result<Arc<ClientConfig>> {
        let verifier = Arc::new(PinnedCertVerifier {
            expected_sha256_hex: expected_sha256_hex.to_lowercase(),
        });
        let cert = CertificateDer::from(me.cert_der.clone());
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(me.key_der.clone()));
        let cfg = ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_client_auth_cert(vec![cert], key)
            .map_err(|e| WireLinkError::Tls(e.to_string()))?;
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
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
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
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::ring::default_provider()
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
                "TLS fingerprint mismatch: expected {}, got {}",
                self.expected_sha256_hex, actual
            )))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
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
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{generate_simple_self_signed, CertifiedKey};
    use rustls::pki_types::ServerName;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_rustls::{TlsAcceptor, TlsConnector};

    fn identity() -> DeviceIdentity {
        let CertifiedKey { cert, key_pair } =
            generate_simple_self_signed(vec!["wirelink.local".to_string()]).unwrap();
        let cert_der = cert.der().to_vec();
        DeviceIdentity {
            fingerprint_sha256: sha256_hex(&cert_der),
            cert_der,
            key_der: key_pair.serialize_der(),
        }
    }

    /// Start a one-shot echo server that trusts only `trusted_fp`. Returns its address and a
    /// handle that resolves to whether the server-side handshake succeeded.
    async fn start_server(
        server: &DeviceIdentity,
        trusted_fp: String,
    ) -> (std::net::SocketAddr, tokio::task::JoinHandle<bool>) {
        let _ = rustls::crypto::ring::default_provider().install_default();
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
            ClientConfig::builder()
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
