//! LocalSend 以自签名证书的 DER 指纹标识设备。未获知对方指纹时，HTTPS 客户端只能先查询设备信息。
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use std::sync::Arc;
use tokio_rustls::{
    TlsAcceptor, TlsConnector,
    rustls::{
        self, ClientConfig, DigitallySignedStruct, DistinguishedName, Error, ServerConfig,
        SignatureScheme,
        client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        crypto::{verify_tls12_signature, verify_tls13_signature},
        pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
        server::danger::{ClientCertVerified, ClientCertVerifier},
    },
};
use x509_parser::parse_x509_certificate;

// 客户端和服务端共用 ring 的 TLS 套件与握手签名验证算法。
// rustls 0.23.48 因 ring 不支持后量子密钥交换而弃用该入口。改用 aws-lc-rs 需新增 C 依赖与 NASM 构建链，
// 局域网会话已按证书指纹核对对端身份，暂保留 ring。
#[allow(deprecated)]
fn default_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

pub(super) fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02X}")).collect()
}
pub(super) fn fingerprint(data: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, data).as_ref())
}
pub(super) fn token() -> String {
    let mut b = [0; 16];
    SystemRandom::new().fill(&mut b).expect("系统随机数不可用");
    hex(&b)
}
pub(super) struct Identity {
    cert: CertificateDer<'static>,
    key: PrivatePkcs8KeyDer<'static>,
    pub id: String,
}
impl Identity {
    pub fn new() -> Result<Self, String> {
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(vec!["PanTools.local".into()])
                .map_err(|e| e.to_string())?;
        let cert = cert.der().clone();
        Ok(Self {
            id: fingerprint(&cert),
            cert,
            key: signing_key.serialize_der().into(),
        })
    }
    pub fn server(&self) -> Result<TlsAcceptor, Error> {
        ServerConfig::builder_with_provider(Arc::new(default_provider()))
            .with_safe_default_protocol_versions()?
            .with_client_cert_verifier(Arc::new(Peer(None)))
            .with_single_cert(vec![self.cert.clone()], self.key.clone_key().into())
            .map(|s| Arc::new(s).into())
    }
    pub fn client(&self, pin: Option<String>) -> Result<TlsConnector, Error> {
        ClientConfig::builder_with_provider(Arc::new(default_provider()))
            .with_safe_default_protocol_versions()?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Peer(pin)))
            .with_client_auth_cert(vec![self.cert.clone()], self.key.clone_key().into())
            .map(|c| Arc::new(c).into())
    }
}

#[derive(Debug)]
struct Peer(Option<String>);
impl Peer {
    fn check(&self, cert: &CertificateDer<'_>) -> Result<(), Error> {
        let bad =
            || Error::InvalidCertificate(rustls::CertificateError::ApplicationVerificationFailure);
        if self
            .0
            .as_ref()
            .is_some_and(|s| !s.eq_ignore_ascii_case(&fingerprint(cert)))
        {
            return Err(bad());
        }
        let (rest, x) = parse_x509_certificate(cert).map_err(|_| bad())?;
        if !rest.is_empty() || !x.validity().is_valid() || x.subject() != x.issuer() {
            return Err(bad());
        }
        x.verify_signature(None).map_err(|_| bad())
    }
}
macro_rules! signatures {
    () => {
        fn verify_tls12_signature(
            &self,
            msg: &[u8],
            cert: &CertificateDer<'_>,
            sig: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            verify_tls12_signature(
                msg,
                cert,
                sig,
                &default_provider().signature_verification_algorithms,
            )
        }
        fn verify_tls13_signature(
            &self,
            msg: &[u8],
            cert: &CertificateDer<'_>,
            sig: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            verify_tls13_signature(
                msg,
                cert,
                sig,
                &default_provider().signature_verification_algorithms,
            )
        }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            default_provider()
                .signature_verification_algorithms
                .supported_schemes()
        }
    };
}
impl ServerCertVerifier for Peer {
    fn verify_server_cert(
        &self,
        c: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        self.check(c)?;
        Ok(ServerCertVerified::assertion())
    }
    signatures!();
}
impl ClientCertVerifier for Peer {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(
        &self,
        c: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        self.check(c)?;
        Ok(ClientCertVerified::assertion())
    }
    signatures!();
}
