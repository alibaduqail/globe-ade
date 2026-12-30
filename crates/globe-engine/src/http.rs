use std::sync::Arc;
use ureq::tls::{Certificate, TlsConfig};

pub(crate) fn native_tls() -> Option<TlsConfig> {
    let certs = rustls_native_certs::load_native_certs().certs;
    if certs.is_empty() {
        return None;
    }
    let roots = certs
        .iter()
        .map(|cert| Certificate::from_der(cert).to_owned());
    Some(
        TlsConfig::builder()
            .unversioned_rustls_crypto_provider(Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .root_certs(roots.into())
            .build(),
    )
}
