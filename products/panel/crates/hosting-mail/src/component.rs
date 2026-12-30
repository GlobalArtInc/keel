use std::net::{IpAddr, UdpSocket};
use std::path::Path;
use std::time::Duration;

use keel::prelude::*;
use keel::sdk::sea_orm::{EntityTrait, PaginatorTrait};
use keel::sdk::system::call_with;
use keel::sdk::tokio::sync::Mutex;
use keel::sdk::tokio::time::Instant;
use keel::sdk::{ProgramPresence, ProgramSetup, tokio};
use keel_host::api::{HostExecutor, Origin, component_programs, component_services, package_fact};
use keel_system::notify::api::Channels;
use tracing::Instrument;

use crate::host::{DOVECOT, POSTFIX};
use crate::signing::Signing;
use crate::wiring::{Doubt, OWN_FILTER, Reason};
use crate::{PRODUCT, domain, mailbox};

pub(crate) const COMPONENT: &str = "hosting.mail";
pub(crate) const PACKAGES: [&str; 2] = ["postfix", "dovecot-core"];
const PROGRAM: &str = "mail";
const RESOLVE: Duration = Duration::from_secs(1);
const SURVEY: Duration = Duration::from_secs(3);
const REMEMBERED: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Standing {
    Finished,
    Unfinished,
    #[default]
    Unknown,
}

#[derive(Default)]
struct Looked {
    at: Option<Instant>,
    standing: Standing,
}

pub(crate) struct Survey {
    signing: Arc<Signing>,
    looked: Arc<Mutex<Looked>>,
}

pub(crate) fn definition() -> ComponentDef {
    ComponentDef::new(COMPONENT, "hosting.mail.component.title")
        .icon("mail")
        .order(60)
        .covers(["hosting_mail"])
        .facts(facts)
        .switch(
            "hosting.mail.component.keeps",
            component_services(PRODUCT, [POSTFIX, DOVECOT]),
        )
        .programs(component_programs(PRODUCT, ["postfix", "dovecot"]))
        .installs(&[PROGRAM])
}

impl Standing {
    fn without_an_end(doubt: Option<&Doubt>) -> Self {
        match doubt.map(|doubt| doubt.reason) {
            Some(Reason::OwnFilter | Reason::RulesSkipped | Reason::OtherService) => Self::Unknown,
            Some(Reason::Unread | Reason::NotWired | Reason::SenderLine) | None => Self::Unfinished,
        }
    }
}

impl Survey {
    pub(crate) fn new(signing: Arc<Signing>) -> Self {
        Self {
            signing,
            looked: Arc::default(),
        }
    }

    pub(crate) async fn standing<P: Send + Sync>(&self, call: &Call<P>) -> Standing {
        let mut looked = Arc::clone(&self.looked).lock_owned().await;
        if looked.at.is_some_and(|at| at.elapsed() < REMEMBERED) {
            return looked.standing;
        }
        let asking = call_with(call, ());
        let signing = Arc::clone(&self.signing);
        let looking = async move {
            let standing = look(&asking, &signing).await;
            *looked = Looked {
                at: Some(Instant::now()),
                standing,
            };
            standing
        };
        tokio::spawn(looking.in_current_span())
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(error = %error, "the look at the setup of the mail broke off, so nothing is said about it");
                Standing::Unknown
            })
    }
}

async fn look(call: &Call<()>, signing: &Signing) -> Standing {
    match tokio::time::timeout(SURVEY, found(call, signing)).await {
        Ok(Ok(standing)) => standing,
        Ok(Err(error)) => {
            tracing::warn!(error = %error, "it is not known whether the setup of the mail is finished, so nothing is said about it");
            Standing::Unknown
        }
        Err(_) => {
            tracing::warn!(
                "the setup of the mail was not looked at in time, so nothing is said about it"
            );
            Standing::Unknown
        }
    }
}

async fn found(call: &Call<()>, signing: &Signing) -> Result<Standing> {
    let programs = call.require::<dyn ProgramSetup>()?;
    match programs.presence(call, PROGRAM).await? {
        ProgramPresence::Installed | ProgramPresence::Foreign => Ok(Standing::Finished),
        ProgramPresence::Absent | ProgramPresence::Partial => {
            let state = signing.state().await;
            let doubt = state.as_deref().and_then(|state| state.doubt.as_ref());
            Ok(Standing::without_an_end(doubt))
        }
    }
}

async fn facts(call: Call<()>) -> Result<ComponentFacts> {
    let host = call.require::<dyn HostExecutor>()?;
    let host = host.on(Origin::new(PRODUCT, call.principal(), call.request_id()));
    let packages = host.pkg();
    let [postfix, dovecot] = PACKAGES;
    let postfix = packages.get(postfix).await;
    let dovecot = packages.get(dovecot).await;
    let sends = !matches!(postfix, Ok(None));
    let mailboxes = mailbox::Entity::find().count(call.db()).await?;
    let facts = package_fact(ComponentFacts::new(), "Postfix", postfix);
    let mut facts = package_fact(facts, "Dovecot", dovecot)
        .holds("hosting.mail.component.mailboxes", mailboxes);
    if mailboxes == 0 {
        let domains = domain::Entity::find().count(call.db()).await?;
        if domains > 0 {
            facts = facts.holds("hosting.mail.component.domains", domains);
        }
    }
    if sends {
        if has_own_filter() {
            facts = facts.holds("hosting.mail.component.own_filter", 1);
        }
        facts = facts.affects("hosting.mail.component.queue", 1);
        if carries_the_panel(call.db()).await {
            facts = facts.affects("hosting.mail.component.panel", 1);
        }
    }
    Ok(facts)
}

pub(crate) fn has_own_filter() -> bool {
    Path::new(OWN_FILTER).try_exists().unwrap_or_else(|error| {
        tracing::warn!(path = OWN_FILTER, error = %error, "it is not known whether the mail goes through a filter of the server, so nothing is said about one");
        false
    })
}

async fn carries_the_panel(db: &Db) -> bool {
    let hosts = match Channels::email_hosts(db).await {
        Ok(hosts) => hosts,
        Err(error) => {
            tracing::warn!(error = %error, "the mail servers of the panel could not be read, so nothing is said about its own mail");
            return false;
        }
    };
    let asked = async {
        for host in &hosts {
            if is_this_server(host).await {
                return true;
            }
        }
        false
    };
    tokio::time::timeout(RESOLVE, asked)
        .await
        .unwrap_or_else(|_| {
            tracing::warn!(
                hosts = hosts.join(", "),
                "the mail servers of the panel were not resolved in time, so nothing is said about its own mail"
            );
            false
        })
}

async fn is_this_server(host: &str) -> bool {
    match tokio::net::lookup_host((host, 0)).await {
        Ok(mut addresses) => addresses.any(|address| own(address.ip())),
        Err(error) => {
            tracing::warn!(host, error = %error, "a mail server of the panel could not be resolved");
            false
        }
    }
}

fn own(address: IpAddr) -> bool {
    UdpSocket::bind((address, 0)).is_ok()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use keel::sdk::runtime::{CallBuilder, Services};
    use keel::sdk::sea_orm::DatabaseConnection;
    use keel::sdk::{ProgramOffer, TaskHandle};
    use keel::types::{Scope, Via};
    use tokio::time::{advance, timeout};

    use super::*;

    struct Programs {
        takes: Duration,
        answer: fn() -> Result<ProgramPresence>,
        asked: AtomicUsize,
    }

    impl Programs {
        fn answering(takes: u64, answer: fn() -> Result<ProgramPresence>) -> Arc<Self> {
            Arc::new(Self {
                takes: Duration::from_secs(takes),
                answer,
                asked: AtomicUsize::new(0),
            })
        }

        fn asked(&self) -> usize {
            self.asked.load(Ordering::Relaxed)
        }
    }

    #[async_trait]
    impl ProgramSetup for Programs {
        async fn preview(&self, _: &Call<()>, _: &str) -> Result<ProgramOffer> {
            unreachable!("nobody asks for a preview")
        }

        async fn start(&self, _: &Call<()>, _: &str) -> Result<String> {
            unreachable!("nobody installs")
        }

        async fn follow(&self, _: &Call<()>, _: &TaskHandle, _: &str) -> Result<()> {
            unreachable!("nobody follows an installation")
        }

        async fn presence(&self, _: &Call<()>, program: &str) -> Result<ProgramPresence> {
            assert_eq!(program, PROGRAM);
            self.asked.fetch_add(1, Ordering::Relaxed);
            tokio::time::sleep(self.takes).await;
            (self.answer)()
        }
    }

    fn asking(programs: &Arc<Programs>) -> Call<()> {
        let client = Principal {
            id: Id::ROOT_ACCOUNT,
            login: "alice".to_owned(),
            level: Level::User,
            account_id: Id::ROOT_ACCOUNT,
            role: "user".to_owned(),
            actor: None,
            scope: Scope::Full,
            assistant: None,
            via: Via::Internal,
            external_id: None,
            origin: None,
            lang: "en".to_owned(),
            grants: BTreeMap::new(),
        };
        let mut services = Services::new();
        let programs: Arc<dyn ProgramSetup> = programs.clone();
        services.provide::<dyn ProgramSetup>(programs);
        CallBuilder::new(client, "req-1")
            .services(Arc::new(services))
            .read(DatabaseConnection::Disconnected)
            .call(())
    }

    #[tokio::test(crate = "keel::sdk::tokio", start_paused = true)]
    async fn one_look_answers_everybody_for_a_while_also_when_its_caller_leaves() {
        let programs = Programs::answering(1, || Ok(ProgramPresence::Partial));
        let call = asking(&programs);
        let survey = Survey::new(Arc::default());
        let gone = timeout(Duration::from_millis(100), survey.standing(&call)).await;
        assert!(gone.is_err());
        let both = tokio::join!(survey.standing(&call), survey.standing(&call));
        assert_eq!(both, (Standing::Unfinished, Standing::Unfinished));
        advance(REMEMBERED - Duration::from_secs(1)).await;
        assert_eq!(survey.standing(&call).await, Standing::Unfinished);
        assert_eq!(programs.asked(), 1);
        advance(Duration::from_secs(1)).await;
        survey.standing(&call).await;
        assert_eq!(programs.asked(), 2);
    }

    #[tokio::test(crate = "keel::sdk::tokio", start_paused = true)]
    async fn nothing_is_known_when_the_agent_errs_or_takes_too_long() {
        let errs = Programs::answering(0, || Err(KeelError::unavailable("host.error.unreachable")));
        let is_slow = Programs::answering(4, || Ok(ProgramPresence::Partial));
        for programs in [errs, is_slow] {
            let survey = Survey::new(Arc::default());
            let standing = survey.standing(&asking(&programs)).await;
            assert_eq!(standing, Standing::Unknown);
        }
    }

    #[test]
    fn beside_a_milter_of_the_server_the_setup_is_not_called_unfinished() {
        for (reason, standing) in [
            (None, Standing::Unfinished),
            (Some(Reason::NotWired), Standing::Unfinished),
            (Some(Reason::OwnFilter), Standing::Unknown),
            (Some(Reason::RulesSkipped), Standing::Unknown),
            (Some(Reason::OtherService), Standing::Unknown),
        ] {
            let doubt = reason.map(|reason| Doubt {
                reason,
                detail: String::new(),
            });
            assert_eq!(
                Standing::without_an_end(doubt.as_ref()),
                standing,
                "{reason:?}"
            );
        }
    }
}
