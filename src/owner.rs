//! Who gets told: the host models that own health checks ([`AlertOwner`]), their recipients and
//! the packaged notification.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, RwLock};

use futures_util::future::BoxFuture;
use laravel::mail::{self, Mailable, Message};
use laravel::model::Model;
use laravel::notification::ReceivesMail;
use laravel::rate_limit::{self, Limit};
use laravel::time::ToSpan;
use package_toolkit_for_rust_laravel::database::{SoftDeletable, query_without_trashed};
use package_toolkit_for_rust_laravel::reference::ModelRef;
use package_toolkit_for_rust_laravel::{async_trait, translation};
use serde_json::{Value, json};

use crate::OwnerId;
use crate::error::AlertsError;
use crate::models::{Alert, HealthCheck};
use crate::result::CheckResult;

/// What one notification is about: a failing (or warning) run of a check, at an escalation
/// level, for the channels the row resolved.
#[derive(Debug, Clone)]
pub struct AlertNotice {
    /// The check key.
    pub check: String,
    /// The check's display name.
    pub name: String,
    /// The stored message of the result (empty when it has none).
    pub message: String,
    /// The channels resolved for this level (`notify_via_levels`, `notify_via`, or
    /// `["mail", "database"]`).
    pub channels: Vec<String>,
    /// The escalation level being notified (0 without a policy).
    pub level: i64,
    /// The escalation group being notified (`None` for the owner's default recipients).
    pub group: Option<String>,
    /// The open alert.
    pub alert: Alert,
    /// The health check row.
    pub row: HealthCheck,
    /// The result being notified about.
    pub result: CheckResult,
}

impl AlertNotice {
    /// The mail subject (`alerts::notifications.subject`).
    pub fn subject(&self) -> String {
        translation::trans_with("alerts::notifications.subject", &[("name", &self.name)])
    }

    /// The mail's lines: the translated headline, then the message when there is one.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![translation::trans_with(
            "alerts::notifications.line",
            &[("name", &self.name)],
        )];
        if !self.message.is_empty() {
            lines.push(self.message.clone());
        }
        lines
    }

    /// The notification's array form (PHP's `toArray()`): `{check, name, message}`.
    pub fn to_value(&self) -> Value {
        json!({ "check": self.check, "name": self.name, "message": self.message })
    }

    /// Whether `channel` is among the resolved channels.
    pub fn via(&self, channel: &str) -> bool {
        self.channels.iter().any(|resolved| resolved == channel)
    }

    /// Mails the packaged [`HealthCheckFailedMail`] to `recipient` when `mail` is among the
    /// channels and the recipient has an address.
    ///
    /// # Errors
    ///
    /// When the mail can't be sent.
    pub async fn mail<R: ReceivesMail + ?Sized>(&self, recipient: &R) -> laravel::Result<()> {
        if !self.via("mail") {
            return Ok(());
        }
        let Some(address) = recipient.mail_address() else {
            return Ok(());
        };
        mail::to(address).send(HealthCheckFailedMail::from(self)).await?;
        Ok(())
    }
}

/// The packaged health-check-failed email (PHP's `HealthCheckFailedNotification` mail).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthCheckFailedMail {
    /// The check key.
    pub check: String,
    /// The subject.
    pub subject: String,
    /// The body lines.
    pub lines: Vec<String>,
}

impl From<&AlertNotice> for HealthCheckFailedMail {
    fn from(notice: &AlertNotice) -> Self {
        Self {
            check: notice.check.clone(),
            subject: notice.subject(),
            lines: notice.lines(),
        }
    }
}

impl Mailable for HealthCheckFailedMail {
    fn build(&self) -> laravel::Result<Message> {
        Ok(Message::new().subject(&self.subject).text(self.lines.join("\n\n")))
    }
}

/// A host model that owns health checks: it names the recipients of each escalation group and
/// delivers the alert. A trashed owner ([`SoftDeletable`]: its `DELETED_AT` column set) is no
/// owner, as PHP's `notifiable` relation under `SoftDeletes` finds none.
///
/// ```ignore
/// #[async_trait]
/// impl AlertOwner for Server {
///     type Recipient = User;
///
///     async fn alert_recipients(&self, group: Option<&str>) -> laravel::Result<Vec<User>> {
///         match group {
///             Some("team") => User::query().filter(User::team_id.eq(self.team_id)).get().await,
///             _ => Ok(User::query().filter(User::id.eq(self.owner_id)).get().await?),
///         }
///     }
/// }
///
/// impl SoftDeletable for Server {} // or `const DELETED_AT` for a soft-deleted model
///
/// providers.add(AlertsServiceProvider::new().owner::<Server>());
/// ```
#[async_trait]
pub trait AlertOwner: Model<Key = OwnerId> + SoftDeletable {
    /// Who receives alerts.
    type Recipient: Model + ReceivesMail;

    /// The recipients of `group`; `None` is the default group (everyone the owner alerts when
    /// the row has no escalation policy).
    async fn alert_recipients(&self, group: Option<&str>) -> laravel::Result<Vec<Self::Recipient>>;

    /// Delivers `notice` to `recipient` (PHP's `Check::notification()` + send). The default mails
    /// the packaged [`HealthCheckFailedMail`] when `mail` is among the channels; override it for
    /// other channels (`database`, Slack, SMS) or your own message.
    async fn send_alert(&self, recipient: &Self::Recipient, notice: &AlertNotice) -> laravel::Result<()> {
        notice.mail(recipient).await
    }
}

type Exists = Arc<dyn Fn(OwnerId) -> BoxFuture<'static, laravel::Result<bool>> + Send + Sync>;
type Notify =
    Arc<dyn Fn(OwnerId, Option<String>, Arc<AlertNotice>) -> BoxFuture<'static, Result<(), AlertsError>> + Send + Sync>;

struct OwnerEntry {
    exists: Exists,
    notify: Notify,
}

/// The registered owner types, by morph name.
#[derive(Default)]
pub struct Owners {
    entries: RwLock<BTreeMap<String, Arc<OwnerEntry>>>,
}

impl fmt::Debug for Owners {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("Owners").field("types", &self.types()).finish()
    }
}

impl Owners {
    /// Registers `M` under its morph name.
    pub fn register<M: AlertOwner>(&self) {
        let entry = OwnerEntry {
            exists: Arc::new(|id| Box::pin(async move { Ok(find::<M>(id).await?.is_some()) })),
            notify: Arc::new(|id, group, notice| Box::pin(notify::<M>(id, group, notice))),
        };
        if let Ok(mut entries) = self.entries.write() {
            entries.insert(M::META.morph.to_owned(), Arc::new(entry));
        }
    }

    /// The registered morph names.
    pub fn types(&self) -> Vec<String> {
        self.entries
            .read()
            .map_or_default(|entries| entries.keys().cloned().collect())
    }

    fn entry(&self, kind: &str) -> Option<Arc<OwnerEntry>> {
        self.entries.read().ok().and_then(|entries| entries.get(kind).cloned())
    }

    /// Whether `owner` is an owner alerts can run for: a registered type whose row exists and isn't
    /// trashed (PHP's `morphTo` under the owner's `SoftDeletes` scope). `false` for an unregistered
    /// type or a key this build doesn't store (a non-canonical integer such as `"05"`).
    ///
    /// Another crate asks this before it hands alerts an owner it read from its own rows, so a gone
    /// owner is skipped as PHP's null relation is, instead of failing the run.
    ///
    /// ```ignore
    /// let owners = laravel::resolve::<Owners>().await?;
    /// if owners.exists(&ModelRef::new("team", 5)).await? {
    ///     OwnerHealth::new(ModelRef::new("team", 5)).run("ping").await?;
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// When the owner's row can't be read.
    pub async fn exists(&self, owner: &ModelRef) -> Result<bool, AlertsError> {
        let (Some(entry), Some(id)) = (self.entry(&owner.kind), crate::keys::of(owner)) else {
            return Ok(false);
        };
        Ok((entry.exists)(id).await?)
    }

    /// Notifies `group`'s recipients of the row's owner. A recipient's failed delivery is
    /// reported and the others still get theirs.
    pub(crate) async fn notify(&self, notice: AlertNotice) -> Result<(), AlertsError> {
        let owner = notice.row.owner();
        let entry = self
            .entry(&owner.kind)
            .ok_or_else(|| AlertsError::InvalidOwner(owner.clone()))?;
        let group = notice.group.clone();
        (entry.notify)(notice.row.notifiable_id, group, Arc::new(notice)).await
    }
}

/// The owner `id` when its row exists and isn't trashed (PHP's `morphTo` under `SoftDeletes`).
async fn find<M: AlertOwner>(id: OwnerId) -> laravel::Result<Option<M>> {
    query_without_trashed::<M>().filter(M::META.key.eq(id)).first().await
}

async fn notify<M: AlertOwner>(
    id: OwnerId,
    group: Option<String>,
    notice: Arc<AlertNotice>,
) -> Result<(), AlertsError> {
    let owner = find::<M>(id)
        .await?
        .ok_or_else(|| AlertsError::InvalidOwner(notice.row.owner()))?;
    let recipients = owner.alert_recipients(group.as_deref()).await?;
    for recipient in &recipients {
        let reference = ModelRef::new(
            M::Recipient::META.morph,
            M::Recipient::META.key.get(recipient).to_string(),
        );
        if let Err(error) = deliver(&owner, recipient, &reference, &notice).await {
            laravel::report(error);
        }
    }
    Ok(())
}

/// The longest throttle window jiff's minute arithmetic takes without overflowing.
const MAX_DECAY_MINUTES: i64 = i32::MAX as i64;

/// One recipient's delivery under the throttle: at most `max_attempts` deliveries per
/// `decay_minutes` for one check, recipient and row (PHP's `RateLimiter::attempt` key). As in PHP,
/// only a delivery counts: the throttle is checked first and spent after the send succeeded, so a
/// failed send is tried again on the next failing run. A throttle of 0 attempts never delivers
/// (PHP's `tooManyAttempts($key, 0)`), and a decay of 0 minutes never holds a delivery back.
async fn deliver<M: AlertOwner>(
    owner: &M,
    recipient: &M::Recipient,
    reference: &ModelRef,
    notice: &AlertNotice,
) -> laravel::Result<()> {
    if notice.row.max_attempts <= 0 {
        return Ok(());
    }
    // A zero decay keeps no throttle: PHP's `RateLimiter::attempt` never stores a hit that
    // expires at once, so every run delivers.
    if notice.row.decay_minutes <= 0 {
        return owner.send_alert(recipient, notice).await;
    }
    // More attempts than the limiter counts can't be spent in practice: the most it holds.
    let max_attempts = u32::try_from(notice.row.max_attempts).unwrap_or(u32::MAX);
    let key = format!("{}{}:{}:{}", notice.check, reference.kind, reference.id, notice.row.id);
    let limit = Limit::per(max_attempts, notice.row.decay_minutes.min(MAX_DECAY_MINUTES).minutes());
    if rate_limit::check(&key, limit).await?.is_err() {
        return Ok(());
    }
    owner.send_alert(recipient, notice).await?;
    rate_limit::hit(&key, limit).await
}
