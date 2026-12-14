//! Reads from the local IMAP server of Proton Mail Bridge.
//!
//! Reading never changes the mailbox: mailboxes are opened with EXAMINE and bodies are fetched
//! with BODY.PEEK, and either of those alone keeps messages from being marked as read. Each call
//! makes its own connection, because the app is local and may restart at any time.

use std::{collections::HashMap, io::ErrorKind, net::Ipv4Addr, sync::Arc};

use async_imap::{
    Client, Session,
    error::Error,
    types::{Fetch, Flag, NameAttribute},
};
use chrono::{DateTime, FixedOffset, NaiveDate};
use futures_util::TryStreamExt;
use tokio::net::TcpStream;
use tokio_rustls::{
    TlsConnector,
    client::TlsStream,
    rustls::{
        self, ClientConfig, DigitallySignedStruct, SignatureScheme,
        client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
        crypto::{CryptoProvider, aws_lc_rs, verify_tls12_signature, verify_tls13_signature},
        pki_types::{CertificateDer, ServerName, UnixTime, pem::PemObject},
    },
};

use super::text::MAX_HEADERS;
use crate::{Refusal, Result, config::MailConfig, refuse};

const LOCKED: &str = "\
Mail is locked: Proton's mail app is not running on the host. After a restart it stays off until the \
owner unlocks it there. Nothing here can do that; tell the owner, and go on without mail.";

type Connection = Session<TlsStream<TcpStream>>;

#[derive(Clone, Default)]
pub struct Criteria {
    pub since: Option<NaiveDate>,
    pub before: Option<NaiveDate>,
    pub unread: bool,
    pub sender: Option<String>,
    pub to: Option<String>,
    pub subject: Option<String>,
    pub text: Option<String>,
}

/// A message as the server has it, possibly only its headers or first part.
pub struct Raw {
    pub uid: u32,
    pub date: DateTime<FixedOffset>,
    pub size: usize,
    pub unread: bool,
    pub flagged: bool,
    pub data: Vec<u8>,
}

/// A mailbox, opened read-only.
pub struct Mailbox {
    pub name: String,
    /// Changes when the server renumbers its messages.
    pub validity: u32,
    session: Connection,
}

pub async fn mailboxes(config: &MailConfig) -> Result<Vec<String>> {
    let mut session = connect(config).await?;
    let names: Vec<_> = session.list(Some(""), Some("*")).await.map_err(lost)?.try_collect().await.map_err(lost)?;
    let _ = session.logout().await;
    let usable = names.iter().filter(|name| !name.attributes().contains(&NameAttribute::NoSelect));
    Ok(usable.map(|name| utf7_imap::decode_utf7_imap(name.name().to_owned())).collect())
}

pub async fn open(config: &MailConfig, name: &str) -> Result<Mailbox> {
    if name.is_empty() || name.len() > 500 || name.chars().any(char::is_control) {
        return refuse("that is not a valid mailbox name");
    }
    let mut session = connect(config).await?;
    match session.examine(utf7_imap::encode_utf7_imap(name.to_owned())).await {
        Ok(mailbox) => Ok(Mailbox { name: name.into(), validity: mailbox.uid_validity.unwrap_or_default(), session }),
        Err(Error::No(_)) => refuse("no such mailbox; use kaylee_mail_list_mailboxes to see the names"),
        Err(error) => Err(lost(error)),
    }
}

impl Mailbox {
    pub async fn search(&mut self, criteria: &Criteria) -> Result<Vec<u32>> {
        let found = self.session.uid_search(query(criteria)?).await.map_err(lost)?;
        Ok(found.into_iter().collect())
    }

    /// Sorted by the date of arrival. The numbers do not follow it: on its first sync, Proton's
    /// mail app gives the newest mail the lowest ones.
    pub async fn newest_first(&mut self, uids: Vec<u32>) -> Result<Vec<u32>> {
        let mut dates: Vec<_> = self
            .fetch(&uids, "INTERNALDATE")
            .await?
            .iter()
            .filter_map(|item| Some((item.internal_date()?, item.uid?)))
            .collect();
        dates.sort_unstable_by(|a, b| b.cmp(a));
        Ok(dates.into_iter().map(|(_, uid)| uid).collect())
    }

    pub async fn headers(&mut self, uids: &[u32]) -> Result<Vec<Raw>> {
        self.raw(uids, &format!("BODY.PEEK[HEADER]<0.{MAX_HEADERS}>")).await
    }

    pub async fn messages(&mut self, uids: &[u32], max_bytes: usize) -> Result<Vec<Raw>> {
        self.raw(uids, &format!("BODY.PEEK[]<0.{max_bytes}>")).await
    }

    /// In the order of `uids`, without messages that have gone meanwhile.
    async fn raw(&mut self, uids: &[u32], section: &str) -> Result<Vec<Raw>> {
        let items = self.fetch(uids, &format!("(INTERNALDATE RFC822.SIZE FLAGS {section})")).await?;
        let mut found: HashMap<u32, Raw> = items
            .iter()
            .filter_map(|item| {
                let data = item.header().or_else(|| item.body())?.to_vec();
                let raw = Raw {
                    uid: item.uid?,
                    date: item.internal_date()?,
                    size: item.size.map_or(data.len(), |size| size as usize),
                    unread: !item.flags().any(|flag| flag == Flag::Seen),
                    flagged: item.flags().any(|flag| flag == Flag::Flagged),
                    data,
                };
                Some((raw.uid, raw))
            })
            .collect();
        Ok(uids.iter().filter_map(|uid| found.remove(uid)).collect())
    }

    async fn fetch(&mut self, uids: &[u32], items: &str) -> Result<Vec<Fetch>> {
        let mut found = Vec::new();
        for some in uids.chunks(500) {
            let set = some.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
            let answers = self.session.uid_fetch(set, items).await.map_err(lost)?;
            found.extend(answers.try_collect::<Vec<_>>().await.map_err(lost)?);
        }
        Ok(found)
    }
}

pub fn query(criteria: &Criteria) -> Result<String> {
    let day = |day: &NaiveDate| day.format("%d-%b-%Y");
    let mut parts = Vec::new();
    if criteria.unread {
        parts.push("UNSEEN".into());
    }
    if let Some(since) = &criteria.since {
        parts.push(format!("SINCE {}", day(since)));
    }
    if let Some(before) = &criteria.before {
        parts.push(format!("BEFORE {}", day(before)));
    }
    if let Some(sender) = &criteria.sender {
        parts.push(format!("FROM {}", quote(sender)?));
    }
    if let Some(to) = &criteria.to {
        parts.push(format!("OR TO {0} CC {0}", quote(to)?));
    }
    if let Some(subject) = &criteria.subject {
        parts.push(format!("SUBJECT {}", quote(subject)?));
    }
    if let Some(text) = &criteria.text {
        parts.push(format!("OR SUBJECT {0} BODY {0}", quote(text)?));
    }
    Ok(if parts.is_empty() { "ALL".into() } else { parts.join(" ") })
}

/// Always quoted, so that a value can never be read as part of the command.
fn quote(value: &str) -> Result<String> {
    if !is_plain(value) {
        return refuse("search text sent to Proton's mail app must be plain ASCII");
    }
    Ok(format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\"")))
}

/// Whether the search of Proton's mail app can look for this.
pub fn is_plain(value: &str) -> bool {
    value.chars().all(|c| c == ' ' || c.is_ascii_graphic())
}

async fn connect(config: &MailConfig) -> Result<Connection> {
    let tcp = TcpStream::connect((Ipv4Addr::LOCALHOST, config.port)).await;
    let tcp = tcp.map_err(|error| match error.kind() {
        ErrorKind::ConnectionRefused => Refusal(LOCKED.into()),
        _ => Refusal("the connection to Proton's mail app failed".into()),
    })?;
    let Ok(certificate) = CertificateDer::from_pem_file(&config.certificate) else {
        return refuse("the certificate in KAYLEE_MAIL_CERT_FILE is not readable; export it again");
    };

    let mut plain = Client::new(tcp);
    plain.read_response().await.map_err(|error| lost(Error::Io(error)))?; // the greeting
    plain.run_command_and_check_ok("STARTTLS", None).await.map_err(lost)?;

    let tls = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("the crypto library supports the default TLS versions")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(OnlyThis::new(certificate)))
        .with_no_client_auth();
    let name = ServerName::from(std::net::IpAddr::from(Ipv4Addr::LOCALHOST));
    let Ok(stream) = TlsConnector::from(Arc::new(tls)).connect(name, plain.into_inner()).await else {
        return refuse("the TLS check on Proton's mail app failed; export its certificate again");
    };
    match Client::new(stream).login(&config.username, &config.password).await {
        Ok(session) => Ok(session),
        Err((Error::No(_), _)) => {
            refuse("Proton's mail app refused the sign-in; check the user name and password it shows")
        }
        Err((error, _)) => Err(lost(error)),
    }
}

/// What a server says can quote what was sent to it, so none of it is passed on.
fn lost(_: Error) -> Refusal {
    Refusal("Proton's mail app broke off or gave an answer Kaylee does not understand".into())
}

/// Trusts exactly one certificate. The app signs its own, which the usual check cannot handle.
#[derive(Debug)]
struct OnlyThis {
    certificate: CertificateDer<'static>,
    provider: CryptoProvider,
}

impl OnlyThis {
    fn new(certificate: CertificateDer<'static>) -> Self {
        OnlyThis { certificate, provider: aws_lc_rs::default_provider() }
    }
}

impl ServerCertVerifier for OnlyThis {
    fn verify_server_cert(
        &self,
        shown: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if *shown == self.certificate {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::CertificateError::ApplicationVerificationFailure.into())
        }
    }

    // The server must still prove that it holds the certificate's key.
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, certificate, signature, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, certificate, signature, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}
