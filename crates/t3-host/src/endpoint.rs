//! A public origin is explicit. Forwarding headers never decide which host
//! a pairing link, WebSocket or browser session belongs to.
use crate::transport::{Stream, WebApp};
use async_io::Async;
use futures_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        crypto::aws_lc_rs,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    },
};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{self, Read},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    sync::Arc,
};
use url::Url;
use zeroize::Zeroizing;

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(tag = "route", rename_all = "camelCase", deny_unknown_fields)]
pub enum Endpoint {
    #[default]
    Local,
    /// The encrypted proxy forwards HTTP to loopback and preserves Host.
    Proxy { origin: String, port: u16 },
    Https {
        origin: String,
        bind: IpAddr,
        certificate: PathBuf,
        private_key: PathBuf,
    },
}

pub struct Prepared {
    pub(super) address: SocketAddr,
    pub(super) origin: Option<String>,
    pub(super) tls: Option<TlsAcceptor>,
    pub(super) web: Option<WebApp>,
}

impl Prepared {
    /// Only the local controller may select code to run on the listener's origin.
    pub fn with_web_dist(mut self, directory: &Path) -> Result<Self, &'static str> {
        self.web = Some(WebApp::open(directory).map_err(
            |_| "Choose a trusted web build directory containing index.html and assets/.",
        )?);
        Ok(self)
    }
}

fn origin(value: &str) -> Result<(String, u16), &'static str> {
    const BAD: &str = "Use an HTTPS origin with a hostname or IP address, an optional port and no path or credentials.";
    let url = Url::parse(value).map_err(|_| BAD)?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || value
            .bytes()
            .any(|c| !c.is_ascii_graphic() || matches!(c, b'@' | b'\\'))
        || value
            .strip_prefix("https://")
            .is_none_or(|rest| rest.strip_suffix('/').unwrap_or(rest).contains('/'))
    {
        return Err(BAD);
    }
    let port = url.port_or_known_default().filter(|p| *p != 0).ok_or(BAD)?;
    Ok((url.origin().ascii_serialization(), port))
}

fn read_pem(path: &Path) -> io::Result<Zeroizing<Vec<u8>>> {
    use rustix::fs::{Mode, OFlags, open};
    const MAX: u64 = 1024 * 1024;
    if !path.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let file = File::from(open(
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )?);
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut pem = Zeroizing::new(Vec::new());
    file.take(MAX + 1).read_to_end(&mut pem)?;
    if pem.len() as u64 > MAX {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(pem)
}

impl Endpoint {
    /// Read key material off the host event loop. The local control channel
    /// carries only the paths chosen by the host's user.
    pub fn prepare(self) -> Result<Prepared, &'static str> {
        use globe_core::policy::{Capability, current};
        let access = match &self {
            Self::Local => Capability::LocalBrowser,
            _ => Capability::Remote,
        };
        if !current().allows(access) {
            return Err("Managed policy disables this connection method.");
        }
        let local = IpAddr::V4(Ipv4Addr::LOCALHOST);
        match self {
            Self::Local => Ok(Prepared {
                address: SocketAddr::new(local, 0),
                origin: None,
                tls: None,
                web: None,
            }),
            Self::Proxy {
                origin: value,
                port,
            } => {
                let (origin, _) = origin(&value)?;
                Ok(Prepared {
                    address: SocketAddr::new(local, port),
                    origin: Some(origin),
                    tls: None,
                    web: None,
                })
            }
            Self::Https {
                origin: value,
                bind,
                certificate,
                private_key,
            } => {
                let (origin, port) = origin(&value)?;
                if bind.is_unspecified()
                    || bind.is_multicast()
                    || matches!(bind,IpAddr::V4(ip) if ip.is_broadcast())
                {
                    return Err("Select one local address to listen on.");
                }
                let chain =
                    read_pem(&certificate).map_err(|_| "Cannot read the certificate chain.")?;
                let certs = CertificateDer::pem_slice_iter(&chain)
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| "Invalid PEM certificate chain.")?;
                let key = read_pem(&private_key).map_err(|_| "Cannot read the TLS private key.")?;
                let key =
                    PrivateKeyDer::from_pem_slice(&key).map_err(|_| "Invalid PEM private key.")?;
                let config =
                    ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
                        .with_safe_default_protocol_versions()
                        .map_err(|_| "TLS is unavailable.")?
                        .with_no_client_auth()
                        .with_single_cert(certs, key)
                        .map_err(|_| "Check the certificate chain and matching private key.")?;
                Ok(Prepared {
                    address: SocketAddr::new(bind, port),
                    origin: Some(origin),
                    tls: Some(TlsAcceptor::from(Arc::new(config))),
                    web: None,
                })
            }
        }
    }
}

pub(super) async fn handshake(
    tls: Option<TlsAcceptor>,
    socket: Async<TcpStream>,
) -> Option<Stream> {
    match tls {
        Some(acceptor) => Some(Box::new(acceptor.accept(socket).await.ok()?)),
        None => Some(Box::new(socket)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_concrete_https_origin_is_advertised_and_proxy_ingress_stays_local() {
        for invalid in [
            "http://host",
            "https://account@host",
            "https://host:0",
            "https://host/path",
            "https://host/?token=x",
            "https://host#x",
            "https://host/..",
            "https:///host",
            "https://host:22\n",
            "https://host\\evil",
        ] {
            assert!(origin(invalid).is_err(), "{invalid}");
        }
        let forward = Endpoint::Proxy {
            origin: "https://HOST:8443/".into(),
            port: 8123,
        }
        .prepare()
        .unwrap();
        assert_eq!(forward.origin.as_deref(), Some("https://host:8443"));
        assert_eq!(forward.address, SocketAddr::from(([127, 0, 0, 1], 8123)));
        assert!(forward.tls.is_none());
        assert_eq!(origin("https://[::1]").unwrap().1, 443);
        assert!(
            Endpoint::Https {
                origin: "https://host".into(),
                bind: Ipv4Addr::UNSPECIFIED.into(),
                certificate: "missing".into(),
                private_key: "missing".into()
            }
            .prepare()
            .is_err()
        );
    }
}
