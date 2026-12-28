use std::fmt;
use std::io;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{Resumption, VerifierBuilderError, WebPkiServerVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::danger::ClientCertVerifier;
use rustls::server::{NoServerSessionStorage, WebPkiClientVerifier};
use rustls::time_provider::TimeProvider;
use rustls::version::TLS13;
use rustls::{
    CertificateError, ClientConfig, DigitallySignedStruct, OtherError, RootCertStore, ServerConfig,
    SignatureScheme,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::{TlsAcceptor, TlsConnector};

use crate::names::{self, Name};
use crate::pki::{self, Authority, Fingerprint, NodeKey, PkiError, PublicKey};
use crate::x509;

pub const NODE_ALPN: &[u8] = b"keel-node/1";
pub const ENROL_ALPN: &[u8] = b"keel-enrol/1";
pub const PEER_ALPN: &[u8] = b"keel-peer/1";

const ANY_PANEL: &str = "panel.keel.internal";

pub type Now = Arc<dyn Fn() -> SystemTime + Send + Sync>;
pub type ServerStream<IO> = tokio_rustls::server::TlsStream<IO>;
pub type ClientStream<IO> = tokio_rustls::client::TlsStream<IO>;

#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    #[error(transparent)]
    Pki(#[from] PkiError),
    #[error("TLS cannot be configured: {0}")]
    Config(#[from] rustls::Error),
    #[error("the certificates cannot be checked: {0}")]
    Verifier(#[from] VerifierBuilderError),
    #[error("the TLS handshake failed: {0}")]
    Handshake(#[source] io::Error),
    #[error("the other side agreed on none of the protocols of this port")]
    Protocol,
    #[error("the other side showed no certificate")]
    NoCertificate,
    #[error("the certificate shown is not that of the expected node of this installation")]
    Stranger,
}

pub struct Identity {
    pub instance: String,
    pub node: String,
    pub root: String,
    pub certificate: String,
    pub key: NodeKey,
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Identity")
            .field("instance", &self.instance)
            .field("node", &self.node)
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl Identity {
    fn chain(&self) -> Result<Vec<CertificateDer<'static>>, TlsError> {
        let certificate = pki::certificate(&self.certificate)?;
        if node_of(&certificate, &self.instance)? != self.node {
            return Err(TlsError::Stranger);
        }
        Ok(vec![certificate])
    }

    fn roots(&self) -> Result<Arc<RootCertStore>, TlsError> {
        Ok(roots(pki::certificate(&self.root)?)?)
    }
}

pub enum Accepted<IO> {
    Enrolling(ServerStream<IO>),
    Node(NodeStream<IO>),
}

pub struct NodeStream<IO> {
    pub node: String,
    pub public_key: PublicKey,
    pub fingerprint: Fingerprint,
    pub stream: ServerStream<IO>,
}

pub struct PanelTls {
    instance: String,
    authority: Fingerprint,
    now: Now,
    acceptor: TlsAcceptor,
    nodes_only: TlsAcceptor,
}

impl PanelTls {
    pub fn new(authority: &Authority, now: Now) -> Result<Self, TlsError> {
        let pair = authority.panel(now())?;
        let root = pki::certificate(authority.certificate_pem())?;
        let nodes = WebPkiClientVerifier::builder_with_provider(roots(root)?, provider())
            .allow_unauthenticated()
            .build()?;
        let config = server(
            nodes,
            pair.chain,
            pair.key.der(),
            &[NODE_ALPN, ENROL_ALPN],
            now.clone(),
        )?;
        let fingerprint = authority.fingerprint();
        Ok(Self::of(authority.instance(), fingerprint, config, now))
    }

    fn of(instance: &str, authority: Fingerprint, config: ServerConfig, now: Now) -> Self {
        let mut nodes_only = config.clone();
        nodes_only.alpn_protocols = vec![NODE_ALPN.to_vec()];
        Self {
            instance: instance.to_owned(),
            authority,
            now,
            acceptor: Arc::new(config).into(),
            nodes_only: Arc::new(nodes_only).into(),
        }
    }

    pub fn instance(&self) -> &str {
        &self.instance
    }

    pub fn authority(&self) -> Fingerprint {
        self.authority
    }

    pub(crate) fn now(&self) -> &Now {
        &self.now
    }

    pub async fn accept<IO>(&self, io: IO, enrolling: bool) -> Result<Accepted<IO>, TlsError>
    where
        IO: AsyncRead + AsyncWrite + Unpin,
    {
        let acceptor = if enrolling {
            &self.acceptor
        } else {
            &self.nodes_only
        };
        let stream = acceptor.accept(io).await.map_err(TlsError::Handshake)?;
        match stream.get_ref().1.alpn_protocol() {
            Some(ENROL_ALPN) => Ok(Accepted::Enrolling(stream)),
            Some(NODE_ALPN) => named(stream, &self.instance).map(Accepted::Node),
            _ => Err(TlsError::Protocol),
        }
    }
}

pub struct NodeTls {
    instance: String,
    node: String,
    root: String,
    connector: TlsConnector,
}

impl NodeTls {
    pub fn new(identity: &Identity) -> Result<Self, TlsError> {
        let panel = PanelVerifier {
            trust: Trust::Root {
                roots: identity.roots()?,
                instance: identity.instance.clone(),
            },
            provider: provider(),
        };
        let own = Some((identity.chain()?, identity.key.der()));
        let config = client(Arc::new(panel), own, NODE_ALPN, Arc::new(NoClock))?;
        Ok(Self {
            instance: identity.instance.clone(),
            node: identity.node.clone(),
            root: identity.root.clone(),
            connector: Arc::new(config).into(),
        })
    }

    pub fn renewed(&self, key: &NodeKey, certificate: &str) -> Result<Self, TlsError> {
        let public_key = key.public_key();
        check_issued(
            &self.root,
            certificate,
            &self.node,
            &self.instance,
            public_key,
        )?;
        Self::new(&Identity {
            instance: self.instance.clone(),
            node: self.node.clone(),
            root: self.root.clone(),
            certificate: certificate.to_owned(),
            key: NodeKey::from_pem(&key.pem())?,
        })
    }

    pub fn instance(&self) -> &str {
        &self.instance
    }

    pub fn node(&self) -> &str {
        &self.node
    }

    pub async fn connect<IO>(&self, io: IO) -> Result<ClientStream<IO>, TlsError>
    where
        IO: AsyncRead + AsyncWrite + Unpin,
    {
        connect(&self.connector, ANY_PANEL.to_owned(), NODE_ALPN, io).await
    }
}

pub struct EnrolTls {
    connector: TlsConnector,
}

pub struct Enrolling<IO> {
    pub instance: String,
    pub stream: ClientStream<IO>,
}

impl EnrolTls {
    pub fn new(authority: Fingerprint) -> Result<Self, TlsError> {
        let panel = PanelVerifier {
            trust: Trust::Authority(authority),
            provider: provider(),
        };
        let config = client(Arc::new(panel), None, ENROL_ALPN, Arc::new(NoClock))?;
        Ok(Self {
            connector: Arc::new(config).into(),
        })
    }

    pub async fn connect<IO>(&self, io: IO) -> Result<Enrolling<IO>, TlsError>
    where
        IO: AsyncRead + AsyncWrite + Unpin,
    {
        let stream = connect(&self.connector, ANY_PANEL.to_owned(), ENROL_ALPN, io).await?;
        match x509::name(leaf(stream.get_ref().1.peer_certificates())?)? {
            Name::Panel { instance } => Ok(Enrolling { instance, stream }),
            Name::Node { .. } => Err(TlsError::Stranger),
        }
    }
}

pub struct PeerTls {
    instance: String,
    acceptor: TlsAcceptor,
    connector: TlsConnector,
}

impl PeerTls {
    pub fn new(identity: &Identity, now: Now) -> Result<Self, TlsError> {
        let roots = identity.roots()?;
        let chain = identity.chain()?;
        let dialers =
            WebPkiClientVerifier::builder_with_provider(roots.clone(), provider()).build()?;
        let listeners = WebPkiServerVerifier::builder_with_provider(roots, provider()).build()?;
        let accepting = server(
            dialers,
            chain.clone(),
            identity.key.der(),
            &[PEER_ALPN],
            now.clone(),
        )?;
        let own = Some((chain, identity.key.der()));
        let connecting = client(listeners, own, PEER_ALPN, Arc::new(Clock(now)))?;
        Ok(Self {
            instance: identity.instance.clone(),
            acceptor: Arc::new(accepting).into(),
            connector: Arc::new(connecting).into(),
        })
    }

    pub async fn accept<IO>(&self, io: IO) -> Result<NodeStream<IO>, TlsError>
    where
        IO: AsyncRead + AsyncWrite + Unpin,
    {
        let stream = self
            .acceptor
            .accept(io)
            .await
            .map_err(TlsError::Handshake)?;
        if stream.get_ref().1.alpn_protocol() != Some(PEER_ALPN) {
            return Err(TlsError::Protocol);
        }
        named(stream, &self.instance)
    }

    pub async fn connect<IO>(&self, node: &str, io: IO) -> Result<ClientStream<IO>, TlsError>
    where
        IO: AsyncRead + AsyncWrite + Unpin,
    {
        let name = names::node_name(node, &self.instance).map_err(PkiError::from)?;
        let stream = connect(&self.connector, name, PEER_ALPN, io).await?;
        let peer = leaf(stream.get_ref().1.peer_certificates())?;
        if node_of(peer, &self.instance)? != node {
            return Err(TlsError::Stranger);
        }
        Ok(stream)
    }
}

async fn connect<IO>(
    connector: &TlsConnector,
    name: String,
    protocol: &[u8],
    io: IO,
) -> Result<ClientStream<IO>, TlsError>
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    let name = ServerName::try_from(name).map_err(|_| TlsError::Stranger)?;
    let stream = connector
        .connect(name, io)
        .await
        .map_err(TlsError::Handshake)?;
    if stream.get_ref().1.alpn_protocol() != Some(protocol) {
        return Err(TlsError::Protocol);
    }
    Ok(stream)
}

fn named<IO>(stream: ServerStream<IO>, instance: &str) -> Result<NodeStream<IO>, TlsError> {
    let certificate = leaf(stream.get_ref().1.peer_certificates())?;
    let public_key = x509::public_key(certificate)?;
    Ok(NodeStream {
        node: node_of(certificate, instance)?,
        fingerprint: public_key.fingerprint(),
        public_key,
        stream,
    })
}

fn leaf<'a>(
    chain: Option<&'a [CertificateDer<'static>]>,
) -> Result<&'a CertificateDer<'static>, TlsError> {
    chain.and_then(<[_]>::first).ok_or(TlsError::NoCertificate)
}

fn node_of(certificate: &CertificateDer<'_>, instance: &str) -> Result<String, TlsError> {
    match x509::name(certificate)? {
        Name::Node {
            node,
            instance: theirs,
        } if theirs == instance => Ok(node),
        _ => Err(TlsError::Stranger),
    }
}

pub(crate) fn check_issued(
    root: &str,
    certificate: &str,
    node: &str,
    instance: &str,
    public_key: &PublicKey,
) -> Result<(), TlsError> {
    let roots = roots(pki::certificate(root)?)?;
    let certificate = pki::certificate(certificate)?;
    if node_of(&certificate, instance)? != node
        || x509::fingerprint(&certificate)? != public_key.fingerprint()
    {
        return Err(TlsError::Stranger);
    }
    let inside = x509::not_before(&certificate)?;
    WebPkiClientVerifier::builder_with_provider(roots, provider())
        .build()?
        .verify_client_cert(&certificate, &[], inside)?;
    Ok(())
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn roots(root: CertificateDer<'_>) -> Result<Arc<RootCertStore>, rustls::Error> {
    let mut roots = RootCertStore::empty();
    roots.add(root)?;
    Ok(Arc::new(roots))
}

fn server(
    clients: Arc<dyn ClientCertVerifier>,
    chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
    protocols: &[&[u8]],
    now: Now,
) -> Result<ServerConfig, rustls::Error> {
    let mut config = ServerConfig::builder_with_details(provider(), Arc::new(Clock(now)))
        .with_protocol_versions(&[&TLS13])?
        .with_client_cert_verifier(clients)
        .with_single_cert(chain, key)?;
    config.alpn_protocols = protocols.iter().map(|protocol| protocol.to_vec()).collect();
    config.session_storage = Arc::new(NoServerSessionStorage {});
    config.send_tls13_tickets = 0;
    Ok(config)
}

fn client(
    servers: Arc<dyn ServerCertVerifier>,
    own: Option<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)>,
    protocol: &[u8],
    clock: Arc<dyn TimeProvider>,
) -> Result<ClientConfig, rustls::Error> {
    let config = ClientConfig::builder_with_details(provider(), clock)
        .with_protocol_versions(&[&TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(servers);
    let mut config = match own {
        Some((chain, key)) => config.with_client_auth_cert(chain, key)?,
        None => config.with_no_client_auth(),
    };
    config.alpn_protocols = vec![protocol.to_vec()];
    config.resumption = Resumption::disabled();
    config.enable_sni = false;
    Ok(config)
}

struct Clock(Now);

impl TimeProvider for Clock {
    fn current_time(&self) -> Option<UnixTime> {
        let since = (self.0)().duration_since(UNIX_EPOCH).ok()?;
        Some(UnixTime::since_unix_epoch(since))
    }
}

impl fmt::Debug for Clock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Clock")
    }
}

#[derive(Debug)]
struct NoClock;

impl TimeProvider for NoClock {
    fn current_time(&self) -> Option<UnixTime> {
        Some(UnixTime::since_unix_epoch(Duration::ZERO))
    }
}

#[derive(Debug)]
enum Trust {
    Root {
        roots: Arc<RootCertStore>,
        instance: String,
    },
    Authority(Fingerprint),
}

#[derive(Debug)]
struct PanelVerifier {
    trust: Trust,
    provider: Arc<CryptoProvider>,
}

impl PanelVerifier {
    fn expected(
        &self,
        panel: &CertificateDer<'_>,
        rest: &[CertificateDer<'_>],
    ) -> Result<(Arc<RootCertStore>, String), rustls::Error> {
        let (trusted, own) = match &self.trust {
            Trust::Root { roots, instance } => (roots.clone(), Some(instance)),
            Trust::Authority(expected) => {
                let root = rest.last().ok_or(CertificateError::UnknownIssuer)?;
                if x509::fingerprint(root).map_err(unreadable)? != *expected {
                    return Err(CertificateError::UnknownIssuer.into());
                }
                (roots(root.clone())?, None)
            }
        };
        match x509::name(panel) {
            Ok(Name::Panel { instance }) if own.is_none_or(|own| *own == instance) => {
                Ok((trusted, instance))
            }
            _ => Err(CertificateError::NotValidForName.into()),
        }
    }
}

impl ServerCertVerifier for PanelVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let (roots, instance) = self.expected(end_entity, intermediates)?;
        let name = names::panel_name(&instance)
            .ok()
            .and_then(|name| ServerName::try_from(name).ok())
            .ok_or(CertificateError::NotValidForName)?;
        let inside = x509::not_before(end_entity).map_err(unreadable)?;
        WebPkiServerVerifier::builder_with_provider(roots, self.provider.clone())
            .build()
            .map_err(|error| rustls::Error::Other(OtherError(Arc::new(error))))?
            .verify_server_cert(end_entity, intermediates, &name, ocsp_response, inside)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        rustls::crypto::verify_tls12_signature(message, cert, dss, algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        rustls::crypto::verify_tls13_signature(message, cert, dss, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn unreadable(_: PkiError) -> rustls::Error {
    CertificateError::BadEncoding.into()
}

#[cfg(test)]
mod tests {
    use rcgen::{
        CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, Issuer, KeyPair,
    };
    use rustls::HandshakeKind;
    use rustls::sign::{CertifiedKey, SingleCertAndKey};
    use rustls::version::TLS12;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};

    use super::*;

    const INSTANCE: &str = "01JFYQ4T5ZK8M2N3P4Q5R6S7T8";
    const ANOTHER: &str = "01JFYQ4T5ZK8M2N3P4Q5R6S7T9";
    const FIRST: &str = "01JFYQ9ABCDEFGHJKMNPQRSTVW";
    const SECOND: &str = "01JFYQ9ABCDEFGHJKMNPQRSTVX";
    const YEAR: Duration = Duration::from_secs(365 * 24 * 60 * 60);

    type Wire = DuplexStream;

    fn at(now: SystemTime) -> Now {
        Arc::new(move || now)
    }

    fn authority(instance: &str) -> Authority {
        Authority::create(instance, SystemTime::now()).unwrap()
    }

    fn identity(authority: &Authority, node: &str, now: SystemTime) -> Identity {
        let key = NodeKey::generate().unwrap();
        let issued = authority.node(node, key.public_key(), now).unwrap();
        assert_eq!(issued.fingerprint, key.fingerprint());
        Identity {
            instance: authority.instance().to_owned(),
            node: node.to_owned(),
            root: authority.certificate_pem().to_owned(),
            certificate: issued.certificate,
            key,
        }
    }

    fn panel(authority: &Authority) -> PanelTls {
        PanelTls::new(authority, Arc::new(SystemTime::now)).unwrap()
    }

    fn posing_as_panel(identity: &Identity) -> PanelTls {
        let clients =
            WebPkiClientVerifier::builder_with_provider(identity.roots().unwrap(), provider())
                .allow_unauthenticated()
                .build()
                .unwrap();
        let mut chain = identity.chain().unwrap();
        chain.push(pki::certificate(&identity.root).unwrap());
        let config = server(
            clients,
            chain,
            identity.key.der(),
            &[NODE_ALPN, ENROL_ALPN],
            at(SystemTime::now()),
        );
        let root = Fingerprint::of_certificate(&identity.root).unwrap();
        let now = at(SystemTime::now());
        PanelTls::of(&identity.instance, root, config.unwrap(), now)
    }

    fn showing(
        authority: &Authority,
        chain: Vec<CertificateDer<'static>>,
        key: &NodeKey,
    ) -> PanelTls {
        let honest = panel(authority);
        let signer = provider().key_provider.load_private_key(key.der()).unwrap();
        let mut config = ServerConfig::clone(honest.acceptor.config());
        config.cert_resolver = Arc::new(SingleCertAndKey::from(CertifiedKey::new(chain, signer)));
        PanelTls::of(&honest.instance, honest.authority, config, honest.now)
    }

    fn panel_named(authority: &Authority, names: &[String]) -> PanelTls {
        let mut issuer = CertificateParams::default();
        issuer.distinguished_name = DistinguishedName::new();
        let subject = format!("Keel {}", authority.instance());
        issuer.distinguished_name.push(DnType::CommonName, subject);
        let issuer = Issuer::new(issuer, KeyPair::from_pem(&authority.key_pem()).unwrap());
        let key = NodeKey::generate().unwrap();
        let mut params = CertificateParams::new(names).unwrap();
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let certificate = params.signed_by(key.public_key(), &issuer).unwrap();
        let root = pki::certificate(authority.certificate_pem()).unwrap();
        showing(authority, vec![certificate.der().clone(), root], &key)
    }

    async fn link(
        panel: &PanelTls,
        node: &NodeTls,
    ) -> (
        Result<Accepted<Wire>, TlsError>,
        Result<ClientStream<Wire>, TlsError>,
    ) {
        let (near, far) = duplex(64 * 1024);
        tokio::join!(panel.accept(near, true), node.connect(far))
    }

    async fn enrol(
        panel: &PanelTls,
        node: &EnrolTls,
    ) -> (
        Result<Accepted<Wire>, TlsError>,
        Result<Enrolling<Wire>, TlsError>,
    ) {
        let (near, far) = duplex(64 * 1024);
        tokio::join!(panel.accept(near, true), node.connect(far))
    }

    async fn raw(panel: &PanelTls, config: ClientConfig) -> Result<Accepted<Wire>, TlsError> {
        let (near, far) = duplex(64 * 1024);
        let connector = TlsConnector::from(Arc::new(config));
        let name = ServerName::try_from(ANY_PANEL).unwrap();
        tokio::join!(panel.accept(near, true), connector.connect(name, far)).0
    }

    fn panel_of(authority: &Authority, instance: &str) -> Arc<PanelVerifier> {
        let root = pki::certificate(authority.certificate_pem()).unwrap();
        Arc::new(PanelVerifier {
            trust: Trust::Root {
                roots: roots(root).unwrap(),
                instance: instance.to_owned(),
            },
            provider: provider(),
        })
    }

    fn distrust<T>(result: Result<T, TlsError>) -> CertificateError {
        let Err(TlsError::Handshake(error)) = result else {
            panic!("the handshake did not fail");
        };
        let error = error.into_inner().unwrap().downcast::<rustls::Error>();
        match *error.unwrap() {
            rustls::Error::InvalidCertificate(error) => error,
            other => panic!("{other}"),
        }
    }

    fn is_of_another_name(error: &CertificateError) -> bool {
        matches!(
            error,
            CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. }
        )
    }

    #[tokio::test]
    async fn an_authority_opened_from_its_key_issues_what_the_first_one_accepts() {
        let first = authority(INSTANCE);
        let opened = Authority::open(INSTANCE, first.certificate_pem(), &first.key_pem()).unwrap();
        assert_eq!(opened.fingerprint(), first.fingerprint());
        assert_eq!(opened.certificate_pem(), first.certificate_pem());
        let identity = identity(&opened, FIRST, SystemTime::now());
        let (accepted, connected) = link(&panel(&first), &NodeTls::new(&identity).unwrap()).await;
        connected.unwrap();
        let Ok(Accepted::Node(shown)) = accepted else {
            panic!("the panel did not accept its node");
        };
        assert_eq!(shown.node, FIRST);
        assert_eq!(shown.fingerprint, identity.key.fingerprint());
        assert_eq!(&shown.public_key, identity.key.public_key());
    }

    #[tokio::test]
    async fn a_node_never_passes_for_a_panel() {
        let authority = authority(INSTANCE);
        let honest = NodeTls::new(&identity(&authority, FIRST, SystemTime::now())).unwrap();
        let newcomer = EnrolTls::new(authority.fingerprint()).unwrap();
        let impostor = posing_as_panel(&identity(&authority, SECOND, SystemTime::now()));
        let refused = distrust(link(&impostor, &honest).await.1);
        assert!(is_of_another_name(&refused), "{refused:?}");
        let refused = distrust(enrol(&impostor, &newcomer).await.1);
        assert!(is_of_another_name(&refused), "{refused:?}");
    }

    #[tokio::test]
    async fn the_certificates_of_a_panel_prove_nothing_without_its_key() {
        let authority = authority(INSTANCE);
        let node = NodeTls::new(&identity(&authority, FIRST, SystemTime::now())).unwrap();
        let newcomer = EnrolTls::new(authority.fingerprint()).unwrap();
        let copied = authority.panel(SystemTime::now()).unwrap().chain;
        let thief = showing(&authority, copied, &NodeKey::generate().unwrap());
        let refused = distrust(link(&thief, &node).await.1);
        assert_eq!(refused, CertificateError::BadSignature);
        let refused = distrust(enrol(&thief, &newcomer).await.1);
        assert_eq!(refused, CertificateError::BadSignature);
    }

    #[tokio::test]
    async fn a_panel_has_exactly_one_name_written_exactly_one_way() {
        let authority = authority(INSTANCE);
        let node = NodeTls::new(&identity(&authority, FIRST, SystemTime::now())).unwrap();
        let newcomer = EnrolTls::new(authority.fingerprint()).unwrap();
        let name = names::panel_name(INSTANCE).unwrap();
        let honest = panel_named(&authority, std::slice::from_ref(&name));
        assert!(link(&honest, &node).await.1.is_ok());
        assert!(enrol(&honest, &newcomer).await.1.is_ok());
        for shown in [
            vec![name.clone(), names::node_name(SECOND, INSTANCE).unwrap()],
            vec![name.clone(), "example.org".to_owned()],
            vec![name.replace("panel.", "*.")],
            vec![name.to_ascii_uppercase()],
        ] {
            let panel = panel_named(&authority, &shown);
            let refused = distrust(enrol(&panel, &newcomer).await.1);
            assert_eq!(refused, CertificateError::NotValidForName, "{shown:?}");
            let refused = distrust(link(&panel, &node).await.1);
            assert_eq!(refused, CertificateError::NotValidForName, "{shown:?}");
        }
    }

    #[tokio::test]
    async fn a_panel_of_another_authority_or_another_installation_is_refused() {
        let ours = authority(INSTANCE);
        let theirs = authority(INSTANCE);
        let node = NodeTls::new(&identity(&ours, FIRST, SystemTime::now())).unwrap();
        let refused = distrust(link(&panel(&theirs), &node).await.1);
        assert!(
            matches!(
                refused,
                CertificateError::UnknownIssuer | CertificateError::BadSignature
            ),
            "{refused:?}"
        );

        let config = client(panel_of(&ours, ANOTHER), None, NODE_ALPN, Arc::new(NoClock)).unwrap();
        let mut node = NodeTls::new(&identity(&ours, FIRST, SystemTime::now())).unwrap();
        node.connector = Arc::new(config).into();
        let refused = distrust(link(&panel(&ours), &node).await.1);
        assert!(is_of_another_name(&refused), "{refused:?}");
    }

    #[tokio::test]
    async fn a_panel_refuses_an_expired_certificate_and_one_of_another_authority() {
        let ours = authority(INSTANCE);
        let expired = identity(&ours, FIRST, SystemTime::now() - 2 * YEAR);
        let refused = distrust(
            link(&panel(&ours), &NodeTls::new(&expired).unwrap())
                .await
                .0,
        );
        assert!(
            matches!(
                refused,
                CertificateError::Expired | CertificateError::ExpiredContext { .. }
            ),
            "{refused:?}"
        );

        let foreign = identity(&authority(INSTANCE), FIRST, SystemTime::now());
        let own = Some((foreign.chain().unwrap(), foreign.key.der()));
        let trusting = panel_of(&ours, INSTANCE);
        let config = client(trusting, own, NODE_ALPN, Arc::new(NoClock)).unwrap();
        let refused = distrust(raw(&panel(&ours), config).await);
        assert!(
            matches!(
                refused,
                CertificateError::UnknownIssuer | CertificateError::BadSignature
            ),
            "{refused:?}"
        );
    }

    #[tokio::test]
    async fn a_node_ten_years_off_in_either_direction_still_reaches_its_panel() {
        let now = SystemTime::now();
        for panel_time in [now - 10 * YEAR, now + 10 * YEAR] {
            let authority = Authority::create(INSTANCE, panel_time).unwrap();
            let panel = PanelTls::new(&authority, at(panel_time)).unwrap();
            let node = NodeTls::new(&identity(&authority, FIRST, panel_time)).unwrap();
            let (accepted, connected) = link(&panel, &node).await;
            assert!(accepted.is_ok() && connected.is_ok());
            let newcomer = EnrolTls::new(authority.fingerprint()).unwrap();
            let (accepted, connected) = enrol(&panel, &newcomer).await;
            assert!(accepted.is_ok() && connected.is_ok());
        }
    }

    #[tokio::test]
    async fn a_newcomer_talks_only_to_the_authority_it_was_told_of() {
        let ours = authority(INSTANCE);
        let newcomer = EnrolTls::new(ours.fingerprint()).unwrap();
        let (accepted, connected) = enrol(&panel(&ours), &newcomer).await;
        assert_eq!(connected.unwrap().instance, INSTANCE);
        assert!(matches!(accepted, Ok(Accepted::Enrolling(_))));

        let theirs = panel(&authority(INSTANCE));
        let (accepted, connected) = enrol(&theirs, &newcomer).await;
        assert_eq!(distrust(connected), CertificateError::UnknownIssuer);
        assert!(matches!(accepted, Err(TlsError::Handshake(_))));

        let forged = authority(INSTANCE).panel(SystemTime::now()).unwrap();
        let root = pki::certificate(ours.certificate_pem()).unwrap();
        let chain = vec![forged.chain[0].clone(), root.clone()];
        let clients = WebPkiClientVerifier::builder_with_provider(roots(root).unwrap(), provider())
            .allow_unauthenticated()
            .build()
            .unwrap();
        let config = server(
            clients,
            chain,
            forged.key.der(),
            &[ENROL_ALPN],
            at(SystemTime::now()),
        );
        let now = at(SystemTime::now());
        let forged = PanelTls::of(INSTANCE, ours.fingerprint(), config.unwrap(), now);
        let (accepted, connected) = enrol(&forged, &newcomer).await;
        let refused = distrust(connected);
        assert!(
            matches!(
                refused,
                CertificateError::UnknownIssuer | CertificateError::BadSignature
            ),
            "{refused:?}"
        );
        assert!(accepted.is_err());
    }

    #[tokio::test]
    async fn every_connection_checks_the_certificates_again() {
        let authority = authority(INSTANCE);
        let panel = panel(&authority);
        let node = NodeTls::new(&identity(&authority, FIRST, SystemTime::now())).unwrap();
        for _ in 0..2 {
            let (accepted, connected) = link(&panel, &node).await;
            let (Ok(Accepted::Node(mut shown)), Ok(mut stream)) = (accepted, connected) else {
                panic!("the node was not accepted");
            };
            shown.stream.write_all(b"x").await.unwrap();
            shown.stream.flush().await.unwrap();
            assert_eq!(stream.read_u8().await.unwrap(), b'x');
            assert_eq!(shown.stream.get_ref().1.server_name(), None);
            let near = shown.stream.get_ref().1.handshake_kind();
            let far = stream.get_ref().1.handshake_kind();
            assert_eq!(near, Some(HandshakeKind::Full));
            assert_eq!(far, Some(HandshakeKind::Full));
        }
    }

    #[tokio::test]
    async fn a_connection_without_a_certificate_a_protocol_or_tls_1_3_is_refused() {
        let authority = authority(INSTANCE);
        let panel = panel(&authority);
        let trusting = panel_of(&authority, INSTANCE);

        let nameless = client(trusting.clone(), None, NODE_ALPN, Arc::new(NoClock)).unwrap();
        assert!(matches!(
            raw(&panel, nameless).await,
            Err(TlsError::NoCertificate)
        ));

        let newcomer = EnrolTls::new(authority.fingerprint()).unwrap();
        let (near, far) = duplex(64 * 1024);
        let (accepted, connected) = tokio::join!(panel.accept(near, false), newcomer.connect(far));
        assert!(matches!(accepted, Err(TlsError::Handshake(_))));
        assert!(connected.is_err());

        let mut silent = client(trusting.clone(), None, ENROL_ALPN, Arc::new(NoClock)).unwrap();
        silent.alpn_protocols.clear();
        assert!(matches!(raw(&panel, silent).await, Err(TlsError::Protocol)));

        let old = ClientConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&TLS12])
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(trusting)
            .with_no_client_auth();
        assert!(matches!(
            raw(&panel, old).await,
            Err(TlsError::Handshake(_))
        ));
    }

    #[tokio::test]
    async fn two_nodes_of_one_installation_know_each_other_by_name() {
        let ours = authority(INSTANCE);
        let now = SystemTime::now();
        let peer = |authority: &Authority, node| {
            PeerTls::new(&identity(authority, node, now), at(now)).unwrap()
        };
        let first = peer(&ours, FIRST);
        let second = peer(&ours, SECOND);
        let meet = async |listener: &PeerTls, dialer: &PeerTls, node| {
            let (near, far) = duplex(64 * 1024);
            tokio::join!(listener.accept(near), dialer.connect(node, far))
        };

        let (accepted, connected) = meet(&second, &first, SECOND).await;
        assert_eq!(accepted.unwrap().node, FIRST);
        connected.unwrap();

        let (_, connected) = meet(&second, &first, FIRST).await;
        let refused = distrust(connected);
        assert!(is_of_another_name(&refused), "{refused:?}");

        let stranger = peer(&authority(INSTANCE), FIRST);
        let (accepted, connected) = meet(&second, &stranger, SECOND).await;
        assert!(accepted.is_err() && connected.is_err());
    }

    #[test]
    fn an_identity_of_another_node_or_with_another_key_is_refused_before_any_connection() {
        let authority = authority(INSTANCE);
        let mut renamed = identity(&authority, FIRST, SystemTime::now());
        renamed.node = SECOND.to_owned();
        assert!(matches!(NodeTls::new(&renamed), Err(TlsError::Stranger)));
        let mut mixed = identity(&authority, FIRST, SystemTime::now());
        mixed.key = NodeKey::generate().unwrap();
        assert!(matches!(NodeTls::new(&mixed), Err(TlsError::Config(_))));
        assert!(!format!("{mixed:?}").contains("BEGIN"));
    }

    #[tokio::test]
    async fn a_renewed_certificate_is_taken_only_for_the_same_node_and_the_new_key() {
        let now = SystemTime::now();
        let ours = authority(INSTANCE);
        let node = NodeTls::new(&identity(&ours, FIRST, now)).unwrap();
        let key = NodeKey::generate().unwrap();
        let issued = |authority: &Authority, node: &str, key: &NodeKey| {
            let issued = authority.node(node, key.public_key(), now).unwrap();
            issued.certificate
        };
        for certificate in [
            issued(&authority(INSTANCE), FIRST, &key),
            issued(&authority(ANOTHER), FIRST, &key),
            issued(&ours, SECOND, &key),
            issued(&ours, FIRST, &NodeKey::generate().unwrap()),
            ours.certificate_pem().to_owned(),
        ] {
            assert!(node.renewed(&key, &certificate).is_err());
        }
        let renewed = node.renewed(&key, &issued(&ours, FIRST, &key)).unwrap();
        let (accepted, _) = link(&panel(&ours), &renewed).await;
        let Ok(Accepted::Node(shown)) = accepted else {
            panic!("the renewed certificate was not accepted");
        };
        assert_eq!(shown.fingerprint, key.fingerprint());
    }
}
