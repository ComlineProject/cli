//! Downloading a release's files.

use miette::Result;

/// Whether an address, after its `http://`, is this machine's.
pub fn is_local(rest: &str) -> bool {
    let host = rest.split(['/', ':']).next().unwrap_or_default();
    host == "127.0.0.1" || host == "localhost"
}

/// The file at `address`, of at most `max` bytes. `None` when it isn't there.
#[cfg(feature = "gen-wasm")]
pub fn get(address: &str, max: u64) -> Result<Option<Vec<u8>>> {
    use miette::miette;

    let failed = |e: ureq::Error| {
        miette!(
            help = "check the network. A proxy is taken from `HTTPS_PROXY`",
            "couldn't download `{address}`: {e}"
        )
    };
    // A redirect can't lead to an unencrypted address either.
    let encrypted = address.starts_with("https://");
    let request = agent()?.get(address).config().https_only(encrypted).build();
    let mut response = match request.call() {
        Ok(response) => response,
        Err(ureq::Error::StatusCode(404)) => return Ok(None),
        Err(e) => return Err(failed(e)),
    };
    // The limit itself counts as over it.
    let body = response.body_mut().with_config().limit(max + 1);
    match body.read_to_vec() {
        Ok(bytes) => Ok(Some(bytes)),
        Err(ureq::Error::BodyExceedsLimit(_)) => Err(miette!(
            "`{address}` is larger than the {max} bytes it can be"
        )),
        Err(e) => Err(failed(e)),
    }
}

/// Without the sandbox there's no installing, so nothing to download for.
#[cfg(not(feature = "gen-wasm"))]
pub fn get(_: &str, _: u64) -> Result<Option<Vec<u8>>> {
    Err(miette::miette!(
        "this build of comline can't install components: it was built without the `gen-wasm` feature"
    ))
}

#[cfg(feature = "gen-wasm")]
fn agent() -> Result<&'static ureq::Agent> {
    use std::sync::{Arc, OnceLock};
    use std::time::Duration;

    use ureq::tls::{Certificate, RootCerts, TlsConfig};

    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    if let Some(agent) = AGENT.get() {
        return Ok(agent);
    }
    // The system's certificates, so an organisation's own count.
    let certificates = rustls_native_certs::load_native_certs().certs;
    if certificates.is_empty() {
        return Err(miette::miette!(
            help = "install the system's `ca-certificates`, or name a file in `SSL_CERT_FILE`",
            "no certificates to check a download's server with"
        ));
    }
    let certificates = certificates
        .iter()
        .map(|c| Certificate::from_der(c.as_ref()).to_owned());
    // Deprecated for having no post-quantum key exchange, which keeps what's sent
    // secret for longer. These files are public, and the alternative doubles what
    // downloading adds to the binary.
    #[allow(deprecated)]
    let crypto = rustls::crypto::ring::default_provider();
    let tls = TlsConfig::builder()
        .root_certs(RootCerts::from(certificates))
        .unversioned_rustls_crypto_provider(Arc::new(crypto))
        .build();
    let config = ureq::Agent::config_builder()
        .tls_config(tls)
        .user_agent(concat!("comline/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .timeout_global(Some(Duration::from_secs(30 * 60)))
        .build();
    Ok(AGENT.get_or_init(|| config.into()))
}
