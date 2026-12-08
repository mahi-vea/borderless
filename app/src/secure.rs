//! Encrypted connections (TLS 1.3) between computers.
//!
//! Every install has its own key and certificate, kept in the settings folder. Both ends prove
//! who they are with their certificate; the app then checks the other computer's fingerprint
//! against the list of computers the person has paired with. A new computer has to be approved
//! on both sides after comparing a short pairing code.

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, SignatureScheme};
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct Identity {
    pub cert: CertificateDer<'static>,
    key_der: Vec<u8>,
    pub fingerprint: String,
}

impl Identity {
    fn key(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(self.key_der.clone()))
    }

    pub fn generate() -> Result<Identity, String> {
        let ck = rcgen::generate_simple_self_signed(vec!["borderless".to_string()]).map_err(|e| e.to_string())?;
        let cert = ck.cert.der().clone();
        let key_der = ck.signing_key.serialize_der();
        let fingerprint = fingerprint(&cert);
        Ok(Identity { cert, key_der, fingerprint })
    }

    /// The identity if it was already created (never creates one).
    pub fn load_existing() -> Option<Identity> {
        let dir = identity_dir()?;
        let c = std::fs::read(dir.join("identity.crt")).ok()?;
        let k = std::fs::read(dir.join("identity.key")).ok()?;
        if c.is_empty() || k.is_empty() {
            return None;
        }
        let cert = CertificateDer::from(c);
        let fingerprint = fingerprint(&cert);
        Some(Identity { cert, key_der: k, fingerprint })
    }

    /// This computer's identity, created the first time and kept in the settings folder.
    pub fn load_or_create() -> Result<Identity, String> {
        let dir = identity_dir().ok_or("no settings folder on this computer")?;
        let (cp, kp) = (dir.join("identity.crt"), dir.join("identity.key"));
        if let (Ok(c), Ok(k)) = (std::fs::read(&cp), std::fs::read(&kp)) {
            if !c.is_empty() && !k.is_empty() {
                let cert = CertificateDer::from(c);
                let fingerprint = fingerprint(&cert);
                return Ok(Identity { cert, key_der: k, fingerprint });
            }
        }
        let id = Identity::generate()?;
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        write_private(&kp, &id.key_der)?;
        std::fs::write(&cp, id.cert.as_ref()).map_err(|e| e.to_string())?;
        Ok(id)
    }
}

fn identity_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("borderless"))
}

/// Write a file only this user can read.
pub fn write_private(path: &std::path::Path, data: &[u8]) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| e.to_string())?;
        f.write_all(data).map_err(|e| e.to_string())
    }
    #[cfg(not(unix))]
    {
        // Files under the user's AppData are only readable by that user by default.
        std::fs::write(path, data).map_err(|e| e.to_string())
    }
}

pub fn fingerprint(der: &[u8]) -> String {
    let d = ring::digest::digest(&ring::digest::SHA256, der);
    d.as_ref().iter().map(|b| format!("{:02X}", b)).collect()
}

/// Short, readable form of a fingerprint for the window: "1A2B-3C4D-5E6F-7A8B".
pub fn short_id(fp: &str) -> String {
    fp.chars()
        .take(16)
        .collect::<Vec<_>>()
        .chunks(4)
        .map(|c| c.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("-")
}

/// Six-digit code both computers show while pairing. It depends on both identities, so a
/// computer sitting in the middle of the connection would make the codes differ.
pub fn pairing_code(a: &str, b: &str) -> String {
    let (x, y) = if a <= b { (a, b) } else { (b, a) };
    let d = ring::digest::digest(&ring::digest::SHA256, format!("borderless-pair|{x}|{y}").as_bytes());
    let n = u32::from_be_bytes([d.as_ref()[0], d.as_ref()[1], d.as_ref()[2], d.as_ref()[3]]) % 1_000_000;
    format!("{:03} {:03}", n / 1000, n % 1000)
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Accepts any certificate *structurally* but still checks the handshake signatures, so the
/// other side must really hold the key. Who to trust is decided by fingerprint afterwards.
#[derive(Debug)]
struct PeerVerifier {
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PeerVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

impl ClientCertVerifier for PeerVerifier {
    fn offer_client_auth(&self) -> bool {
        true
    }
    fn client_auth_mandatory(&self) -> bool {
        true
    }
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

fn tls_err(e: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}

/// An encrypted connection. Clone the reader and writer halves for separate threads.
pub struct Secure {
    conn: Arc<Mutex<rustls::Connection>>,
    tcp: TcpStream,
    pub peer_fingerprint: String,
}

impl Secure {
    pub fn server(tcp: TcpStream, id: &Identity) -> io::Result<Secure> {
        let p = provider();
        let verifier = Arc::new(PeerVerifier { provider: p.clone() });
        let cfg = rustls::ServerConfig::builder_with_provider(p)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(tls_err)?
            .with_client_cert_verifier(verifier)
            .with_single_cert(vec![id.cert.clone()], id.key())
            .map_err(tls_err)?;
        let conn = rustls::ServerConnection::new(Arc::new(cfg)).map_err(tls_err)?;
        Self::finish(tcp, rustls::Connection::Server(conn))
    }

    pub fn client(tcp: TcpStream, id: &Identity) -> io::Result<Secure> {
        let p = provider();
        let verifier = Arc::new(PeerVerifier { provider: p.clone() });
        let cfg = rustls::ClientConfig::builder_with_provider(p)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(tls_err)?
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_client_auth_cert(vec![id.cert.clone()], id.key())
            .map_err(tls_err)?;
        let name = ServerName::try_from("borderless").map_err(tls_err)?;
        let conn = rustls::ClientConnection::new(Arc::new(cfg), name).map_err(tls_err)?;
        Self::finish(tcp, rustls::Connection::Client(conn))
    }

    fn finish(mut tcp: TcpStream, mut conn: rustls::Connection) -> io::Result<Secure> {
        tcp.set_nodelay(true).ok();
        let old = tcp.read_timeout().ok().flatten();
        tcp.set_read_timeout(Some(Duration::from_secs(10)))?;
        while conn.is_handshaking() {
            conn.complete_io(&mut tcp)?;
        }
        // Push out anything still pending from the handshake.
        while conn.wants_write() {
            conn.write_tls(&mut tcp)?;
        }
        tcp.set_read_timeout(old)?;
        conn.set_buffer_limit(None);
        let peer = conn
            .peer_certificates()
            .and_then(|c| c.first())
            .map(|c| fingerprint(c.as_ref()))
            .ok_or_else(|| tls_err("the other computer sent no identity"))?;
        Ok(Secure { conn: Arc::new(Mutex::new(conn)), tcp, peer_fingerprint: peer })
    }

    pub fn tcp(&self) -> &TcpStream {
        &self.tcp
    }

    pub fn reader(&self) -> io::Result<SecureReader> {
        Ok(SecureReader { conn: self.conn.clone(), tcp: self.tcp.try_clone()?, buf: vec![0u8; 16 * 1024], start: 0, end: 0 })
    }

    pub fn writer(&self) -> io::Result<SecureWriter> {
        Ok(SecureWriter { conn: self.conn.clone(), tcp: self.tcp.try_clone()? })
    }
}

pub struct SecureReader {
    conn: Arc<Mutex<rustls::Connection>>,
    tcp: TcpStream,
    buf: Vec<u8>,
    /// Encrypted bytes read from the network but not yet handed to the TLS engine.
    start: usize,
    end: usize,
}

impl Read for SecureReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            {
                let mut c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
                match c.reader().read(out) {
                    Ok(n) => return Ok(n),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(e) => return Err(e),
                }
                // Nothing decrypted is waiting, so it's safe to feed more encrypted bytes.
                if self.start < self.end {
                    let mut slice = &self.buf[self.start..self.end];
                    let before = slice.len();
                    c.read_tls(&mut slice)?;
                    self.start += before - slice.len();
                    c.process_new_packets().map_err(tls_err)?;
                    continue;
                }
            }
            // Wait for more encrypted bytes without holding the lock.
            let n = self.tcp.read(&mut self.buf)?;
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed"));
            }
            self.start = 0;
            self.end = n;
        }
    }
}

pub struct SecureWriter {
    conn: Arc<Mutex<rustls::Connection>>,
    tcp: TcpStream,
}

impl Write for SecureWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let out = {
            let mut c = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            c.writer().write_all(data)?;
            let mut v = Vec::with_capacity(data.len() + 64);
            while c.wants_write() {
                c.write_tls(&mut v)?;
            }
            v
        };
        // Send without holding the lock, so reading never waits on a slow network.
        self.tcp.write_all(&out)?;
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{read_msg, write_msg, Msg};
    use std::net::TcpListener;

    #[test]
    fn encrypted_roundtrip_and_fingerprints() {
        let (a, b) = (Identity::generate().unwrap(), Identity::generate().unwrap());
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let bf = b.fingerprint.clone();
        let t = std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            let sec = Secure::server(s, &a).unwrap();
            assert_eq!(sec.peer_fingerprint, bf);
            let mut r = sec.reader().unwrap();
            let mut w = sec.writer().unwrap();
            let m = read_msg(&mut r).unwrap();
            write_msg(&mut w, &m).unwrap();
            a.fingerprint.clone()
        });
        let sec = Secure::client(TcpStream::connect(addr).unwrap(), &b).unwrap();
        let mut w = sec.writer().unwrap();
        let mut r = sec.reader().unwrap();
        write_msg(&mut w, &Msg::Clipboard { text: "secret".into() }).unwrap();
        assert!(matches!(read_msg(&mut r).unwrap(), Msg::Clipboard { text } if text == "secret"));
        let af = t.join().unwrap();
        assert_eq!(sec.peer_fingerprint, af);
        assert_eq!(pairing_code(&af, &b.fingerprint), pairing_code(&b.fingerprint, &af));
    }
}
