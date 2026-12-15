//! Talks to the local IMAP server of Proton Mail Bridge.
//!
//! Reading never changes the mailbox: mailboxes are opened with EXAMINE and bodies are fetched
//! with BODY.PEEK, and either of those alone keeps messages from being marked as read. Each call
//! makes its own connection, because the app is local and may restart at any time.
//!
//! Only `Changing` opens a mailbox with SELECT, and each of its methods checks where messages go. It
//! sets the read and star flags, moves mail between the inbox, Archive and the owner's folders, and
//! adds or removes the owner's labels. Nothing here may delete mail, or put it in Trash, Spam, Drafts or
//! Sent: there is no plain EXPUNGE, and the only UID EXPUNGE is inside a label, where Proton's app takes
//! the label off and keeps the message.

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
    let names = list(&mut session).await?;
    let _ = session.logout().await;
    Ok(names.into_iter().filter(|(_, selectable)| *selectable).map(|(name, _)| name.name).collect())
}

/// Every mailbox, and whether it can be opened.
async fn list(session: &mut Connection) -> Result<Vec<(Listed, bool)>> {
    let names: Vec<_> = session.list(Some(""), Some("*")).await.map_err(lost)?.try_collect().await.map_err(lost)?;
    Ok(names
        .iter()
        .map(|name| {
            let decoded = utf7_imap::decode_utf7_imap(name.name().to_owned());
            let kind = kind(&decoded, name.attributes());
            (Listed { name: decoded, kind }, !name.attributes().contains(&NameAttribute::NoSelect))
        })
        .collect())
}

pub async fn open(config: &MailConfig, name: &str) -> Result<Mailbox> {
    check_name(name)?;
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

/// What a mailbox is to Proton's mail app, which decides what may change there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Inbox,
    Archive,
    /// One of the owner's folders, named Folders/….
    Folder,
    /// One of the owner's labels, named Labels/…. A message can have many.
    Label,
    /// Trash, Spam, Drafts, Sent, All Mail, Starred, and anything unknown. Kaylee changes no place there.
    Other,
}

impl Kind {
    /// The places a message is in one of at a time. Kaylee moves mail only between these.
    pub fn is_folder(self) -> bool {
        matches!(self, Kind::Inbox | Kind::Archive | Kind::Folder)
    }
}

#[derive(Clone, Debug)]
pub struct Listed {
    pub name: String,
    pub kind: Kind,
}

/// By what the app marks a mailbox as, before its name, so that a folder named like Trash is still Trash.
fn kind(name: &str, attributes: &[NameAttribute]) -> Kind {
    use NameAttribute::*;
    let special =
        |attribute: &NameAttribute| matches!(attribute, NoSelect | All | Drafts | Flagged | Junk | Sent | Trash);
    if attributes.iter().any(special) {
        Kind::Other
    } else if name == "INBOX" {
        Kind::Inbox
    } else if attributes.contains(&Archive) {
        Kind::Archive
    } else if name.starts_with("Folders/") {
        Kind::Folder
    } else if name.starts_with("Labels/") {
        Kind::Label
    } else {
        Kind::Other
    }
}

/// The flags that Kaylee sets: read, and starred.
#[derive(Clone, Copy)]
pub enum Mark {
    Seen,
    Flagged,
}

/// A mailbox opened with SELECT, so that its messages can change.
pub struct Changing {
    pub name: String,
    pub kind: Kind,
    /// Changes when the server renumbers its messages.
    pub validity: u32,
    mailboxes: Vec<Listed>,
    can_move: bool,
    can_expunge_one: bool,
    session: Connection,
}

pub async fn open_for_changes(config: &MailConfig, name: &str) -> Result<Changing> {
    check_name(name)?;
    let mut session = connect(config).await?;
    let capabilities = session.capabilities().await.map_err(lost)?;
    let (can_move, can_expunge_one) = (capabilities.has_str("MOVE"), capabilities.has_str("UIDPLUS"));
    let mailboxes: Vec<_> = list(&mut session).await?.into_iter().filter(|(_, open)| *open).map(|(l, _)| l).collect();
    let Some(kind) = mailboxes.iter().find(|listed| listed.name == name).map(|listed| listed.kind) else {
        return refuse("no such mailbox; use kaylee_mail_list_mailboxes to see the names");
    };
    match session.select(utf7_imap::encode_utf7_imap(name.to_owned())).await {
        Ok(mailbox) => Ok(Changing {
            name: name.into(),
            kind,
            validity: mailbox.uid_validity.unwrap_or_default(),
            mailboxes,
            can_move,
            can_expunge_one,
            session,
        }),
        Err(Error::No(_)) => refuse("no such mailbox; use kaylee_mail_list_mailboxes to see the names"),
        Err(error) => Err(lost(error)),
    }
}

impl Changing {
    /// The messages of `uids` that are still here, each with whether it is read and whether it is starred.
    pub async fn flags(&mut self, uids: &[u32]) -> Result<HashMap<u32, (bool, bool)>> {
        let set = uid_set(uids);
        let answers = self.session.uid_fetch(set, "(FLAGS)").await.map_err(lost)?;
        let items: Vec<_> = answers.try_collect().await.map_err(lost)?;
        Ok(items
            .iter()
            .filter_map(|item| {
                let has = |wanted: Flag| item.flags().any(|flag| flag == wanted);
                Some((item.uid?, (has(Flag::Seen), has(Flag::Flagged))))
            })
            .collect())
    }

    pub async fn set(&mut self, uids: &[u32], flag: Mark, on: bool) -> Result<()> {
        let name = match flag {
            Mark::Seen => "\\Seen",
            Mark::Flagged => "\\Flagged",
        };
        let sign = if on { '+' } else { '-' };
        self.store(uids, &format!("{sign}FLAGS.SILENT ({name})")).await
    }

    /// The first mailbox of this kind, such as the Archive.
    pub fn find(&self, kind: Kind) -> Option<String> {
        self.mailboxes.iter().find(|listed| listed.kind == kind).map(|listed| listed.name.clone())
    }

    /// Only from one folder to another, and only with MOVE, which the app does in one step. Moving with COPY,
    /// a delete mark and EXPUNGE could delete mail if it broke off half way, so that is never done.
    pub fn may_move_to(&self, target: &str) -> Result<()> {
        if !self.kind.is_folder() {
            return refuse(
                "only mail in INBOX, Archive or one of the owner's folders (Folders/…) can be moved; list or \
                 search that mailbox for the message, and use the id from there",
            );
        }
        if !self.is(target, Kind::is_folder) {
            return refuse(
                "mail can only be moved to INBOX, Archive or one of the owner's existing folders (Folders/…); \
                 never to Trash, Spam, Drafts, Sent, All Mail, Starred or a label, and Kaylee cannot make folders",
            );
        }
        if target == self.name {
            return refuse("those messages are in that mailbox already");
        }
        if !self.can_move {
            return refuse("Proton's mail app does not offer MOVE here, so Kaylee does not move mail");
        }
        Ok(())
    }

    pub async fn move_to(&mut self, uids: &[u32], target: &str) -> Result<()> {
        self.may_move_to(target)?;
        let target = utf7_imap::encode_utf7_imap(target.to_owned());
        self.session.uid_mv(uid_set(uids), target).await.map_err(lost)
    }

    /// Copying into a label is how Proton's app adds the label. The message stays where it is.
    pub fn may_add_label(&self, label: &str) -> Result<()> {
        if !matches!(self.kind, Kind::Inbox | Kind::Archive | Kind::Folder | Kind::Label) {
            return refuse(
                "labels can only be added to mail in INBOX, Archive, a folder or a label; list or search one of \
                 those for the message, and use the id from there",
            );
        }
        if !self.is(label, |kind| kind == Kind::Label) {
            return refuse("that is not one of the owner's labels (Labels/…); Kaylee cannot make labels");
        }
        if label == self.name {
            return refuse("those messages have that label already");
        }
        Ok(())
    }

    pub async fn add_label(&mut self, uids: &[u32], label: &str) -> Result<()> {
        self.may_add_label(label)?;
        let label = utf7_imap::encode_utf7_imap(label.to_owned());
        self.session.uid_copy(uid_set(uids), label).await.map_err(lost)
    }

    pub fn may_remove_label(&self) -> Result<()> {
        if self.kind != Kind::Label {
            return refuse(
                "to take a label off, use ids listed from that label: kaylee_mail_list with mailbox Labels/…",
            );
        }
        if !self.can_expunge_one {
            return refuse("Proton's mail app does not offer UIDPLUS here, so Kaylee does not take labels off");
        }
        Ok(())
    }

    /// Inside a label, expunging a message takes only the label off: it stays in its folder, and does not go to
    /// Trash. That was checked against Proton's app. Only the given messages are expunged, never others that
    /// another client marked for deletion. If the call is cut off between the two steps, the delete mark stays on
    /// the label's copy only, so a later expunge there, by any client, also only takes the label off.
    pub async fn remove_label(&mut self, uids: &[u32]) -> Result<()> {
        self.may_remove_label()?;
        self.store(uids, "+FLAGS.SILENT (\\Deleted)").await?;
        if let Err(error) = self.session.run_command_and_check_ok(format!("UID EXPUNGE {}", uid_set(uids))).await {
            // Take the mark off again, so that the label stays as it was.
            let _ = self.store(uids, "-FLAGS.SILENT (\\Deleted)").await;
            return Err(lost(error));
        }
        Ok(())
    }

    pub async fn done(mut self) {
        let _ = self.session.logout().await;
    }

    fn is(&self, name: &str, wanted: impl Fn(Kind) -> bool) -> bool {
        self.mailboxes.iter().any(|listed| listed.name == name && wanted(listed.kind))
    }

    /// The library's own `uid_store` and `uid_expunge` end quietly when the app answers NO, so these commands
    /// are sent as they are, and only the app's OK counts as done.
    async fn store(&mut self, uids: &[u32], change: &str) -> Result<()> {
        self.session.run_command_and_check_ok(format!("UID STORE {} {change}", uid_set(uids))).await.map_err(lost)
    }
}

fn uid_set(uids: &[u32]) -> String {
    uids.iter().map(u32::to_string).collect::<Vec<_>>().join(",")
}

fn check_name(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 500 || name.chars().any(char::is_control) {
        return refuse("that is not a valid mailbox name");
    }
    Ok(())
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
