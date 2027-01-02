//! SMTP: the `EmailSender` every mail of the gateway goes through, and the channel that mails
//! budget alerts to the recipients configured for the budget account and the mails of a new or
//! rotated key to its owner; a test of it mails the administrator who asked. A connection is always
//! encrypted (implicit TLS on port 465, STARTTLS required otherwise), so credentials and bodies
//! never cross the network in clear.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use lettre::message::header::ContentType;
use lettre::message::{Mailbox, Message};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Certificate, Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport, Tokio1Executor};
use litellm_domain::alerting::AlertType;
use litellm_domain::ids::{ApiKeyId, UserId};
use litellm_domain::integrations::DeliveryError;
use litellm_infra_http::{PolicyLookup, PolicyViolation};
use litellm_ports::alerting::{
    AlertChannel, AlertDelivery, AlertRepo, ChannelCx, ChannelKind, EmailError, EmailSender, Mail,
    RecipientRepo, RenderedAlert, address_sha256,
};
use litellm_ports::integration::RepoError;
use litellm_util::secret::SecretValue;
use serde::Deserialize;

use crate::permanent;
use crate::templates::{
    BUDGET_TEMPLATE, KEY_CREATED_TEMPLATE, KEY_ROTATED_TEMPLATE, alert_mail, key_created_mail,
    key_rotated_mail, test_mail,
};

pub const IMPLICIT_TLS_PORT: u16 = 465;
pub const DEFAULT_MAX_BUDGET_ALERT_EMAILS: usize = 10;
pub const PASSWORD_SECRET: &str = "password";

const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsMode {
    Implicit,
    Starttls,
}

impl TlsMode {
    pub fn for_port(port: u16) -> TlsMode {
        if port == IMPLICIT_TLS_PORT {
            TlsMode::Implicit
        } else {
            TlsMode::Starttls
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub sender: String,
    pub tls_ca_pem: Option<String>,
    pub max_budget_alert_emails: Option<usize>,
}

pub struct SmtpSettings {
    pub host: String,
    pub port: u16,
    pub tls: TlsMode,
    pub credentials: Option<(String, SecretValue)>,
    pub sender: String,
    pub root_ca_pem: Option<String>,
}

impl SmtpSettings {
    pub fn from_config(
        config: &SmtpConfig,
        secrets: &BTreeMap<String, SecretValue>,
    ) -> Result<SmtpSettings, EmailError> {
        let credentials = match &config.username {
            Some(user) => {
                let password = secrets
                    .get(PASSWORD_SECRET)
                    .ok_or(EmailError::NotConfigured)?;
                Some((user.clone(), password.clone()))
            }
            None => None,
        };
        Ok(SmtpSettings {
            host: config.host.clone(),
            port: config.port,
            tls: TlsMode::for_port(config.port),
            credentials,
            sender: config.sender.clone(),
            root_ca_pem: config.tls_ca_pem.clone(),
        })
    }
}

/// Sends through the platform SMTP server: its host is resolved under the platform URL policy
/// (`PolicyLookup`, design §8.14: metadata, link-local and internal addresses the operator did not
/// allow are refused) and each send connects to the checked address, the certificate still
/// verified against the configured host name.
pub struct SmtpSender {
    host: String,
    port: u16,
    tls: Tls,
    credentials: Option<Credentials>,
    sender: Mailbox,
    lookup: PolicyLookup,
}

fn tls_parameters(settings: &SmtpSettings) -> Result<TlsParameters, EmailError> {
    let mut builder = TlsParameters::builder(settings.host.clone());
    if let Some(pem) = &settings.root_ca_pem {
        let cert = Certificate::from_pem(pem.as_bytes()).map_err(|_| EmailError::NotConfigured)?;
        builder = builder.add_root_certificate(cert);
    }
    builder
        .build_rustls()
        .map_err(|_| EmailError::NotConfigured)
}

impl SmtpSender {
    pub fn new(settings: &SmtpSettings, lookup: PolicyLookup) -> Result<SmtpSender, EmailError> {
        let sender: Mailbox = settings
            .sender
            .parse()
            .map_err(|_| EmailError::NotConfigured)?;
        let params = tls_parameters(settings)?;
        let tls = match settings.tls {
            TlsMode::Implicit => Tls::Wrapper(params),
            TlsMode::Starttls => Tls::Required(params),
        };
        let credentials = settings
            .credentials
            .as_ref()
            .map(|(user, password)| Credentials::new(user.clone(), password.expose().to_owned()));
        Ok(SmtpSender {
            host: settings.host.clone(),
            port: settings.port,
            tls,
            credentials,
            sender,
            lookup,
        })
    }

    /// The transport to the checked address of the configured host; a host with no address the
    /// policy allows is refused before any connection.
    async fn transport(&self) -> Result<AsyncSmtpTransport<Tokio1Executor>, EmailError> {
        let addresses = self.lookup.resolve(&self.host).await.map_err(|error| {
            if error.downcast_ref::<PolicyViolation>().is_some() {
                tracing::warn!(%error, "smtp_host_refused");
                EmailError::NotConfigured
            } else {
                tracing::warn!(%error, "smtp_host_unresolved");
                EmailError::Retryable
            }
        })?;
        let address = addresses.first().ok_or(EmailError::NotConfigured)?;
        let mut builder =
            AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(address.to_string())
                .port(self.port)
                .tls(self.tls.clone())
                .timeout(Some(TIMEOUT));
        if let Some(credentials) = &self.credentials {
            builder = builder.credentials(credentials.clone());
        }
        Ok(builder.build())
    }

    /// Connects and logs in like a send does, and mails nobody.
    async fn check(&self) -> Result<(), EmailError> {
        match self.transport().await?.test_connection().await {
            Ok(true) => Ok(()),
            Ok(false) => Err(EmailError::Retryable),
            Err(error) => {
                tracing::warn!(permanent = error.is_permanent(), "smtp check failed");
                Err(classify(&error))
            }
        }
    }
}

fn message(sender: &Mailbox, mail: Mail) -> Result<Message, EmailError> {
    let mut builder = Message::builder().from(sender.clone());
    for to in &mail.to {
        let mailbox: Mailbox = to.parse().map_err(|_| EmailError::Permanent)?;
        builder = builder.to(mailbox);
    }
    builder
        .subject(mail.subject)
        .header(ContentType::TEXT_PLAIN)
        .body(mail.body)
        .map_err(|_| EmailError::Permanent)
}

fn classify(error: &lettre::transport::smtp::Error) -> EmailError {
    if error.is_permanent() || error.is_tls() {
        EmailError::Permanent
    } else {
        EmailError::Retryable
    }
}

impl EmailSender for SmtpSender {
    fn send<'a>(&'a self, mail: Mail) -> BoxFuture<'a, Result<(), EmailError>> {
        Box::pin(async move {
            if mail.to.is_empty() {
                return Err(EmailError::Permanent);
            }
            let message = message(&self.sender, mail)?;
            self.transport()
                .await?
                .send(message)
                .await
                .map(|_| ())
                .map_err(|error| {
                    tracing::warn!(permanent = error.is_permanent(), "smtp send failed");
                    classify(&error)
                })
        })
    }
}

fn delivery_error(error: EmailError) -> DeliveryError {
    match error {
        EmailError::Retryable => DeliveryError::Retryable { retry_after: None },
        EmailError::Permanent => permanent("smtp_rejected"),
        EmailError::NotConfigured => permanent("smtp_not_configured"),
    }
}

/// Mails the event mails of SMTP: a budget alert to each address configured for its budget
/// account, up to the cap, and the mail of a new or rotated key to the key's owner. Every recipient gets a message
/// of their own and a delivery row naming the address by hash and the template by name.
pub struct SmtpChannel {
    recipients: Arc<dyn RecipientRepo>,
    log: Arc<dyn AlertRepo>,
    /// Resolution of the SMTP host under the platform URL policy (SMTP channels are gateway-wide).
    lookup: PolicyLookup,
}

/// One event mail: who it goes to, the template name the delivery log keeps and the text.
struct Planned {
    recipients: Vec<String>,
    template: &'static str,
    subject: String,
    body: String,
}

fn unreadable(error: RepoError) -> DeliveryError {
    tracing::warn!(%error, "mail recipients could not be read");
    DeliveryError::Retryable { retry_after: None }
}

impl SmtpChannel {
    pub fn new(
        recipients: Arc<dyn RecipientRepo>,
        log: Arc<dyn AlertRepo>,
        lookup: PolicyLookup,
    ) -> SmtpChannel {
        SmtpChannel {
            recipients,
            log,
            lookup,
        }
    }

    async fn record(
        &self,
        cx: &ChannelCx<'_>,
        msg: &RenderedAlert,
        mail: (&str, &str),
        delivered: bool,
    ) {
        let (template, to) = mail;
        let delivery = AlertDelivery {
            channel: cx.channel,
            alert_type: msg.alert_type,
            dedup_key: msg.dedup_key.clone(),
            result: if delivered { "delivered" } else { "failed" },
            template: Some(template.to_owned()),
            recipient_sha256: Some(address_sha256(to)),
            at: cx.now,
        };
        if let Err(error) = self.log.record_delivery(&delivery).await {
            tracing::warn!(%error, "mail delivery row was not written");
        }
    }

    /// A key mail: to the active owner of the key the alert names, with the key id only.
    async fn owner_mail(
        &self,
        msg: &RenderedAlert,
        template: &'static str,
        text: fn(ApiKeyId) -> (String, String),
    ) -> Result<Planned, DeliveryError> {
        let key = msg.key.ok_or(permanent("no_recipients"))?;
        let owner = self.recipients.key_owner(key).await.map_err(unreadable)?;
        let (subject, body) = text(key);
        Ok(Planned {
            recipients: owner.into_iter().collect(),
            template,
            subject,
            body,
        })
    }

    /// The mail an alert stands for; an alert of any other type is not an event mail.
    async fn plan(&self, msg: &RenderedAlert, cap: usize) -> Result<Planned, DeliveryError> {
        match msg.alert_type {
            AlertType::BudgetAlerts => {
                let scope = msg
                    .budget_scope
                    .as_ref()
                    .ok_or(permanent("no_recipients"))?;
                let recipients = self
                    .recipients
                    .recipients(scope, cap)
                    .await
                    .map_err(unreadable)?;
                let (subject, body) = alert_mail(msg);
                Ok(Planned {
                    recipients,
                    template: BUDGET_TEMPLATE,
                    subject,
                    body,
                })
            }
            AlertType::NewVirtualKeyCreated => {
                self.owner_mail(msg, KEY_CREATED_TEMPLATE, key_created_mail)
                    .await
            }
            AlertType::KeyRotated => {
                self.owner_mail(msg, KEY_ROTATED_TEMPLATE, key_rotated_mail)
                    .await
            }
            _ => Err(permanent("smtp_event_not_mailed")),
        }
    }

    fn sender(
        &self,
        config: &SmtpConfig,
        cx: &ChannelCx<'_>,
    ) -> Result<SmtpSender, DeliveryError> {
        SmtpSettings::from_config(config, cx.secrets)
            .and_then(|settings| SmtpSender::new(&settings, self.lookup.clone()))
            .map_err(delivery_error)
    }

    /// Mails `tester` and nobody else; a caller without an address (the master key) has the
    /// connection and the login checked. A test leaves no delivery row.
    async fn deliver_test(
        &self,
        cx: &ChannelCx<'_>,
        tester: Option<UserId>,
    ) -> Result<(), DeliveryError> {
        let config = SmtpConfig::deserialize(cx.config).map_err(|_| permanent("config_invalid"))?;
        let address = match tester {
            Some(user) => self
                .recipients
                .user_address(user)
                .await
                .map_err(unreadable)?,
            None => None,
        };
        let sender = self.sender(&config, cx)?;
        let outcome = match address {
            Some(to) => {
                let (subject, body) = test_mail();
                sender
                    .send(Mail {
                        to: vec![to],
                        subject,
                        body,
                    })
                    .await
            }
            None => sender.check().await,
        };
        outcome.map_err(delivery_error)
    }

    async fn deliver(&self, cx: &ChannelCx<'_>, msg: &RenderedAlert) -> Result<(), DeliveryError> {
        let config = SmtpConfig::deserialize(cx.config).map_err(|_| permanent("config_invalid"))?;
        let cap = config
            .max_budget_alert_emails
            .unwrap_or(DEFAULT_MAX_BUDGET_ALERT_EMAILS);
        let planned = self.plan(msg, cap).await?;
        if planned.recipients.is_empty() {
            return Err(permanent("no_recipients"));
        }
        let sender = self.sender(&config, cx)?;
        let mut delivered = 0usize;
        let mut first_error = None;
        for to in &planned.recipients {
            let mail = Mail {
                to: vec![to.clone()],
                subject: planned.subject.clone(),
                body: planned.body.clone(),
            };
            let outcome = sender.send(mail).await;
            self.record(cx, msg, (planned.template, to.as_str()), outcome.is_ok())
                .await;
            match outcome {
                Ok(()) => delivered += 1,
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        match (first_error, delivered) {
            (None, _) => Ok(()),
            (Some(error), 0) => Err(delivery_error(error)),
            (Some(_), _) => Err(permanent("partial_delivery")),
        }
    }
}

impl AlertChannel for SmtpChannel {
    fn kind(&self) -> ChannelKind {
        ChannelKind::Smtp
    }

    fn send<'a>(
        &'a self,
        cx: &'a ChannelCx<'a>,
        msg: &'a RenderedAlert,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(self.deliver(cx, msg))
    }

    fn send_test<'a>(
        &'a self,
        cx: &'a ChannelCx<'a>,
        _msg: &'a RenderedAlert,
        tester: Option<UserId>,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(self.deliver_test(cx, tester))
    }
}
