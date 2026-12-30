//! Optional HTTPS origin for home-screen installs. The CA signs one local
//! server certificate. Only the server key survives provisioning.
use super::*;
use axum::extract::connect_info::Connected;
use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
    KeyUsagePurpose,
};
use std::{fs, io, path::Path};
use time::OffsetDateTime;
use tokio::{net::TcpStream, task::JoinSet};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{self, pki_types::PrivatePkcs8KeyDer},
    server::TlsStream,
};

pub(super) const PORT: u16 = 47112;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(serde::Serialize, serde::Deserialize)]
struct Identity {
    ip: IpAddr,
    expires: i64,
    root: Vec<u8>,
    leaf: Vec<u8>,
    key: Vec<u8>,
}
impl Identity {
    fn issue(ip: IpAddr) -> Result<Self> {
        let start = OffsetDateTime::now_utc() - time::Duration::days(1);
        let end = start + time::Duration::days(365);
        let mut ca = CertificateParams::default();
        ca.not_before = start;
        ca.not_after = end;
        ca.distinguished_name.push(
            DnType::CommonName,
            format!("AES Companion {}", &key()?[..8]),
        );
        ca.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        let signer = KeyPair::generate()?;
        let root = ca.self_signed(&signer)?;
        let mut leaf = CertificateParams::new(vec![ip.to_string()])?;
        leaf.not_before = start;
        leaf.not_after = end;
        leaf.distinguished_name
            .push(DnType::CommonName, "AES Companion");
        leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        leaf.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        leaf.use_authority_key_identifier_extension = true;
        let server = KeyPair::generate()?;
        let cert = leaf.signed_by(&server, &root, &signer)?;
        Ok(Self {
            ip,
            expires: end.unix_timestamp(),
            root: root.der().to_vec(),
            leaf: cert.der().to_vec(),
            key: server.serialize_der(),
        })
    }

    fn load(settings: &Path, ip: IpAddr, provision: bool) -> Result<Self> {
        // Keep the private server identity outside the folder opened for export.
        let path = settings.join("CompanionTLS.json");
        match fs::read(&path) {
            Ok(bytes) => {
                let identity: Self = serde_json::from_slice(&bytes)?;
                if identity.ip == ip
                    && identity.expires > OffsetDateTime::now_utc().unix_timestamp()
                {
                    return Ok(identity);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        if !provision {
            return Err(
                "Address changed or certificate expired. Choose Install app to set up HTTPS again."
                    .into(),
            );
        }
        let identity = Self::issue(ip)?;
        fs::create_dir_all(settings)?;
        let tmp = path.with_extension("tmp");
        let mut options = fs::OpenOptions::new();
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.write(true).create(true).truncate(true).open(&tmp)?;
        serde_json::to_writer(&mut file, &identity)?;
        drop(file);
        fs::rename(tmp, path)?;
        Ok(identity)
    }

    fn acceptor(&self) -> Result<TlsAcceptor> {
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![self.leaf.clone().into()],
            PrivatePkcs8KeyDer::from(self.key.clone()).into(),
        )?;
        Ok(TlsAcceptor::from(Arc::new(config)))
    }
}

pub(super) struct Server {
    task: tokio::task::JoinHandle<()>,
    address: SocketAddr,
    expires: i64,
    root: Vec<u8>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Server {
    pub(super) fn ready(&self) -> bool {
        !self.task.is_finished() && self.expires > OffsetDateTime::now_utc().unix_timestamp()
    }
    pub(super) fn url(&self) -> String {
        format!("https://{}/", self.address)
    }
}

impl Lan {
    pub(super) fn listen_app(&mut self, provision: bool) -> Result<Option<AppSetup>> {
        let settings = self
            .file
            .as_deref()
            .and_then(Path::parent)
            .ok_or("Missing AES settings folder.")?;
        let ip = local_ip()?;
        let address = SocketAddr::new(ip, PORT);
        if !self
            .app_server
            .as_ref()
            .is_some_and(|s| s.address == address && s.ready())
        {
            self.app_server = None;
            let identity = Identity::load(settings, ip, provision)?;
            let rt = phone::web_runtime()?;
            let _guard = rt.enter();
            let socket = tokio::net::TcpSocket::new_v4()?;
            socket
                .bind(address)
                .map_err(|e| format!("Cannot open HTTPS port {PORT}. {e}"))?;
            let incoming = Incoming {
                socket: socket.listen(64)?,
                tls: identity.acceptor()?,
                pending: JoinSet::new(),
            };
            let app = phone::router().into_make_service_with_connect_info::<Endpoint>();
            let task = rt.spawn(async move {
                let _ = axum::serve(incoming, app).await;
            });
            self.app_server = Some(Server {
                task,
                address,
                expires: identity.expires,
                root: identity.root,
            });
        }
        if !provision {
            return Ok(None);
        }
        let server = self.app_server.as_ref().unwrap();
        let folder = settings.join("Companion Certificate");
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("AES-Companion.crt"), &server.root)?;
        let mut random = [0; 4];
        getrandom::fill(&mut random).map_err(|e| e.to_string())?;
        Ok(Some(AppSetup {
            pin: format!("{:08}", u32::from_be_bytes(random) % 100_000_000),
            folder,
            address: server.url(),
            fingerprint: Sha256::digest(&server.root)[..8]
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect(),
        }))
    }
}

// One slow TLS handshake must not block other connections or the initial
// parallel requests for the manifest, worker and icons.
struct Incoming {
    socket: tokio::net::TcpListener,
    tls: TlsAcceptor,
    pending: JoinSet<Option<(TlsStream<TcpStream>, SocketAddr)>>,
}
impl axum::serve::Listener for Incoming {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;
    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }
    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            tokio::select! {
                Some(result) = self.pending.join_next(), if !self.pending.is_empty() => {
                    if let Ok(Some(pair)) = result { return pair; }
                }
                (stream, peer) = axum::serve::Listener::accept(&mut self.socket), if self.pending.len() < 24 => {
                    if !stream.local_addr().is_ok_and(|a| phone::neighbour(peer.ip(), a.ip())) { continue; }
                    let tls = self.tls.clone();
                    self.pending.spawn(async move {
                        let socket = tokio::time::timeout(Duration::from_secs(5), tls.accept(stream)).await.ok()?.ok()?;
                        Some((socket, peer))
                    });
                }
            }
        }
    }
}
impl Connected<axum::serve::IncomingStream<'_, Incoming>> for Endpoint {
    fn connect_info(stream: axum::serve::IncomingStream<'_, Incoming>) -> Self {
        Self {
            local: stream.io().get_ref().0.local_addr().ok(),
            peer: stream.remote_addr().ip(),
        }
    }
}
