//! TLS 1.3 with a certificate on both ends.
//!
//! Certificates are self-signed, so the handshake only proves that the other side holds the
//! private key for the certificate it showed. Who that is gets decided afterwards, by comparing
//! the certificate's fingerprint with the paired devices.

use crate::identity::{fingerprint, Identity};
use std::{io, sync::Arc};
use tokio::net::TcpStream;
use tokio_rustls::rustls::{
    self,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{ring, verify_tls13_signature, CryptoProvider},
    pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime},
    server::danger::{ClientCertVerified, ClientCertVerifier},
    DigitallySignedStruct, DistinguishedName, Error, SignatureScheme,
};
use tokio_rustls::{TlsAcceptor, TlsConnector};

pub type Stream = tokio_rustls::TlsStream<TcpStream>;

#[derive(Debug)]
struct AnyCert(Arc<CryptoProvider>);

macro_rules! signatures {
    () => {
        fn verify_tls12_signature(
            &self,
            _: &[u8],
            _: &CertificateDer<'_>,
            _: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            Err(Error::General("TLS 1.3 only".into()))
        }
        fn verify_tls13_signature(
            &self,
            msg: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            verify_tls13_signature(msg, cert, dss, &self.0.signature_verification_algorithms)
        }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
    };
}

impl ServerCertVerifier for AnyCert {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        Ok(ServerCertVerified::assertion())
    }
    signatures!();
}

impl ClientCertVerifier for AnyCert {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, Error> {
        Ok(ClientCertVerified::assertion())
    }
    signatures!();
}

pub struct Tls {
    acceptor: TlsAcceptor,
    connector: TlsConnector,
}

impl Tls {
    // ring keeps the binary small and is fast on phones without a C toolchain.
    #[allow(deprecated)]
    pub fn new(me: &Identity) -> Result<Self, Error> {
        let provider = Arc::new(ring::default_provider());
        let any = Arc::new(AnyCert(provider.clone()));
        let cert = vec![CertificateDer::from(me.cert.clone())];
        let key = || PrivatePkcs8KeyDer::from(me.key.clone()).into();
        let v = &[&rustls::version::TLS13];

        let mut server = rustls::ServerConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(v)?
            .with_client_cert_verifier(any.clone())
            .with_single_cert(cert.clone(), key())?;
        server.send_tls13_tickets = 0;
        let mut client = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(v)?
            .dangerous()
            .with_custom_certificate_verifier(any)
            .with_client_auth_cert(cert, key())?;
        client.resumption = rustls::client::Resumption::disabled();
        client.enable_sni = false;
        Ok(Self { acceptor: Arc::new(server).into(), connector: Arc::new(client).into() })
    }

    pub async fn accept(&self, s: TcpStream) -> io::Result<(Stream, String)> {
        let t: Stream = self.acceptor.accept(s).await?.into();
        let fp = peer(&t)?;
        Ok((t, fp))
    }

    pub async fn connect(&self, s: TcpStream) -> io::Result<(Stream, String)> {
        let name = ServerName::try_from("pairova.local").expect("valid name");
        let t: Stream = self.connector.connect(name, s).await?.into();
        let fp = peer(&t)?;
        Ok((t, fp))
    }
}

fn peer(s: &Stream) -> io::Result<String> {
    s.get_ref()
        .1
        .peer_certificates()
        .and_then(|c| c.first())
        .map(|c| fingerprint(c))
        .ok_or_else(|| io::Error::other("no certificate"))
}

/// A secret only the two ends of this TLS session know.
pub fn exporter(s: &Stream) -> io::Result<[u8; 32]> {
    let out = [0u8; 32];
    match s {
        tokio_rustls::TlsStream::Client(c) => c.get_ref().1.export_keying_material(out, b"EXPORTER-pairova-pair", None),
        tokio_rustls::TlsStream::Server(c) => c.get_ref().1.export_keying_material(out, b"EXPORTER-pairova-pair", None),
    }
    .map_err(io::Error::other)
}
