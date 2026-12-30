use std::borrow::Cow;
use std::collections::BTreeSet;
use std::iter;
use std::os::fd::OwnedFd;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::time::Duration;

use keel_types::AgentAccount;
use rustix::io::{FdFlags, fcntl_setfd};
use serde_json::Value;

use super::locks::{Claim, Locks};
use super::turns::Object;
use super::{Call, Context, Dest, Jobs, jobs};
use crate::attest::{self, Message};
use crate::contact::Contact;
use crate::peer::{Caller, Peer};
use crate::policy::Product;
use crate::protocol::{ERROR_IO, Failure};

type Handler = dyn Fn(&OperationCall<'_>, Value) -> Result<Value, Failure> + Send + Sync;
type Opener = dyn Fn(&OperationCall<'_>, Value) -> Result<(Value, OwnedFd), Failure> + Send + Sync;
type Accessor = dyn Fn(&Value) -> Result<Access, Failure> + Send + Sync;

enum Answering {
    Plain(Box<Handler>),
    Stream(Box<Opener>),
}

#[derive(Debug)]
pub(crate) struct Returned {
    pub(crate) data: Value,
    pub(crate) stream: Option<OwnedFd>,
}

impl Returned {
    pub(super) fn plain(data: Value) -> Self {
        Self { data, stream: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Host,
    Object(String),
    Home {
        root: String,
        name: String,
        beside: Vec<(String, String)>,
    },
}

pub struct Operation {
    name: String,
    class: String,
    access: Box<Accessor>,
    limit: Option<Duration>,
    at_console: bool,
    handler: Answering,
}

impl Operation {
    pub fn new(
        name: &str,
        class: &str,
        handler: impl Fn(&OperationCall<'_>, Value) -> Result<Value, Failure> + Send + Sync + 'static,
    ) -> Self {
        Self {
            name: name.to_owned(),
            class: class.to_owned(),
            access: Box::new(|_| Ok(Access::Host)),
            limit: None,
            at_console: false,
            handler: Answering::Plain(Box::new(handler)),
        }
    }

    pub fn stream(
        name: &str,
        class: &str,
        handler: impl Fn(&OperationCall<'_>, Value) -> Result<(Value, OwnedFd), Failure>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            name: name.to_owned(),
            class: class.to_owned(),
            access: Box::new(|_| Ok(Access::Read)),
            limit: None,
            at_console: false,
            handler: Answering::Stream(Box::new(handler)),
        }
    }

    pub fn access(
        mut self,
        access: impl Fn(&Value) -> Result<Access, Failure> + Send + Sync + 'static,
    ) -> Self {
        self.access = Box::new(access);
        self
    }

    pub fn answers_within(mut self, limit: Duration) -> Self {
        self.limit = Some(limit);
        self
    }

    pub fn at_console(mut self) -> Self {
        self.at_console = true;
        self
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn class(&self) -> &str {
        &self.class
    }

    pub(super) fn limit(&self) -> Option<Duration> {
        self.limit
    }

    pub(super) fn is_at_console(&self) -> bool {
        self.at_console
    }

    pub(super) fn is_stream(&self) -> bool {
        matches!(self.handler, Answering::Stream(_))
    }

    pub fn access_of(&self, args: &Value) -> Result<Access, Failure> {
        let args = given(args);
        catch_unwind(AssertUnwindSafe(|| (self.access)(&args))).unwrap_or_else(|_| {
            Err(Failure::new(
                ERROR_IO,
                format!("{} panicked while it named what it works on", self.name),
            ))
        })
    }

    pub(super) fn granted<'a>(
        &self,
        product: &'a Product,
        product_id: &str,
    ) -> Result<&'a Value, Failure> {
        granted(product, product_id, &self.class, &self.name)
    }
}

fn granted<'a>(
    product: &'a Product,
    product_id: &str,
    class: &str,
    whose: &str,
) -> Result<&'a Value, Failure> {
    product.classes.get(class).ok_or_else(|| {
        Failure::policy(format!(
            "the product {product_id} is not granted the policy class {class} of {whose}"
        ))
    })
}

pub struct Template {
    id: String,
    text: String,
    check: Option<String>,
}

impl Template {
    pub fn new(id: &str, text: &str, check: Option<&str>) -> Self {
        Self {
            id: id.to_owned(),
            text: text.to_owned(),
            check: check.map(str::to_owned),
        }
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn check(&self) -> Option<&str> {
        self.check.as_deref()
    }
}

pub struct OperationCall<'a> {
    context: &'a Context,
    call: &'a Call<'a>,
    class: &'a str,
    policy: &'a Value,
    caller: Caller,
    operates: bool,
}

impl OperationCall<'_> {
    pub fn product(&self) -> &str {
        self.call.product_id
    }

    pub fn policy(&self) -> &Value {
        self.policy
    }

    pub fn caller_uid(&self) -> u32 {
        self.call.admitted
    }

    pub fn system_root(&self) -> &Path {
        &self.call.policy.tools().system_root
    }

    pub fn timeout(&self, tool: &str) -> Duration {
        self.call.policy.timeout(tool)
    }

    pub fn caller(&self) -> Caller {
        self.caller
    }

    pub fn contact(&self) -> Option<Contact> {
        self.context.contact()
    }

    pub fn resolve(&self, root: &str, name: &str) -> Result<PathBuf, Failure> {
        self.call.resolve(&Dest {
            root: root.to_owned(),
            name: name.to_owned(),
        })
    }

    pub fn account(&self, name: &str) -> Result<AgentAccount, Failure> {
        jobs::account_of(self.call, name)
    }

    pub fn has_account(&self, name: &str) -> Result<bool, Failure> {
        jobs::has_account(self.call, name)
    }

    pub fn jobs(&self) -> Jobs<'_> {
        if self.operates {
            Jobs::of(self.call)
        } else {
            Jobs::closed(self.call)
        }
    }

    pub fn authenticate(&self, purpose: &str, bytes: &[u8]) -> Result<[u8; 32], Failure> {
        attest::authenticate(self.agent_dir(), &self.message(purpose, bytes))
    }

    pub fn is_authentic(&self, purpose: &str, bytes: &[u8], tag: &[u8]) -> Result<bool, Failure> {
        attest::is_authentic(self.agent_dir(), &self.message(purpose, bytes), tag)
    }

    fn agent_dir(&self) -> &Path {
        &self.call.policy.tools().agent_dir
    }

    fn message<'m>(&'m self, purpose: &'m str, bytes: &'m [u8]) -> Message<'m> {
        Message {
            product: self.product(),
            class: self.class,
            purpose,
            bytes,
        }
    }
}

pub(super) fn claim(
    call: &Call<'_>,
    locks: &Locks,
    operation: &Operation,
    args: &Value,
) -> Result<Claim, Failure> {
    let policy = operation.granted(call.product, call.product_id)?;
    Ok(match operation.access_of(args)? {
        Access::Read => locks.read(&operation.name),
        Access::Host => locks.host(),
        Access::Object(key) => locks.objects([Object::Named {
            class: operation.class.clone(),
            key,
        }]),
        Access::Home { root, name, beside } => {
            let directory = |(root, name): (String, String)| {
                let root = policy.get(&root).and_then(Value::as_str).ok_or_else(|| {
                    Failure::policy(format!(
                        "the policy class {} names no {root} root",
                        operation.class
                    ))
                })?;
                let dest = Dest {
                    root: root.to_owned(),
                    name,
                };
                call.resolve(&dest).map(Object::Directory)
            };
            let directories = iter::once((root, name))
                .chain(beside)
                .map(directory)
                .collect::<Result<BTreeSet<_>, _>>()?;
            locks.objects(directories)
        }
    })
}

pub(crate) fn of_the_agent<T>(
    context: &Context,
    product: &str,
    class: &str,
    whose: &str,
    operates: bool,
    act: impl FnOnce(&OperationCall<'_>) -> T,
) -> Result<T, Failure> {
    let call = context.call(product)?;
    let policy = granted(call.product, product, class, whose)?;
    Ok(act(&OperationCall {
        context,
        call: &call,
        class,
        policy,
        caller: Caller::Agent,
        operates,
    }))
}

pub(super) fn run(
    context: &Context,
    call: &Call<'_>,
    peer: Peer,
    operation: &Operation,
    args: &Value,
) -> Result<Returned, Failure> {
    let policy = operation.granted(call.product, call.product_id)?;
    let call = OperationCall {
        context,
        call,
        class: &operation.class,
        policy,
        caller: peer.caller,
        operates: true,
    };
    let args = given(args).into_owned();
    match &operation.handler {
        Answering::Plain(handler) => handler(&call, args).map(Returned::plain),
        Answering::Stream(opener) => {
            let (data, stream) = opener(&call, args)?;
            fcntl_setfd(&stream, FdFlags::CLOEXEC)
                .map_err(|error| Failure::io("the flags of the stream", &error.into()))?;
            Ok(Returned {
                data,
                stream: Some(stream),
            })
        }
    }
}

fn given(args: &Value) -> Cow<'_, Value> {
    if args.is_null() {
        Cow::Owned(Value::Object(Default::default()))
    } else {
        Cow::Borrowed(args)
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;

    use rustix::io::fcntl_getfd;

    use super::super::answered;
    use super::*;
    use crate::policy::Policy;
    use crate::protocol::{Actor, Request};

    #[test]
    fn a_stream_is_close_on_exec_whatever_its_handler_left() {
        let policy =
            Policy::parse("policy:\n  products:\n    demo: { classes: { probe: {} } }\n").unwrap();
        let mut context = Context::new(policy, 0, PathBuf::from("/nonexistent"));
        let inherited = Operation::stream("probe.open", "probe", |_, args| {
            let (kernel, _) = UnixStream::pair().unwrap();
            fcntl_setfd(&kernel, FdFlags::empty()).unwrap();
            Ok((args, OwnedFd::from(kernel)))
        });
        context.extend(vec![inherited], Vec::new()).unwrap();
        let context = Arc::new(context);
        let request = Request {
            id: 1,
            op: "probe.open".to_owned(),
            actor: Actor {
                login: "alice".to_owned(),
                level: "user".to_owned(),
            },
            request_id: "req-1".to_owned(),
            product: "demo".to_owned(),
            node: None,
            args: Value::Null,
        };
        let stream = answered(&context, &request).unwrap().stream.unwrap();
        assert_eq!(fcntl_getfd(&stream).unwrap(), FdFlags::CLOEXEC);
    }
}
