use std::iter;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

use super::turns::{Object, Turns};
use super::{Call, Dest};
use crate::protocol::{ERROR_IO, Failure};

type Handler = dyn Fn(&OperationCall<'_>, Value) -> Result<Value, Failure> + Send + Sync;
type Accessor = dyn Fn(&Value) -> Result<Access, Failure> + Send + Sync;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    Host,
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
    handler: Box<Handler>,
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
            handler: Box::new(handler),
        }
    }

    pub fn access(
        mut self,
        access: impl Fn(&Value) -> Result<Access, Failure> + Send + Sync + 'static,
    ) -> Self {
        self.access = Box::new(access);
        self
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn class(&self) -> &str {
        &self.class
    }

    pub fn access_of(&self, args: &Value) -> Result<Access, Failure> {
        catch_unwind(AssertUnwindSafe(|| (self.access)(args))).unwrap_or_else(|_| {
            Err(Failure::new(
                ERROR_IO,
                format!("{} panicked while it named what it works on", self.name),
            ))
        })
    }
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
    call: &'a Call<'a>,
    policy: &'a Value,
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

    pub fn timeout(&self, tool: &str) -> Duration {
        self.call.policy.timeout(tool)
    }

    pub fn resolve(&self, root: &str, name: &str) -> Result<PathBuf, Failure> {
        self.call.resolve(&Dest {
            root: root.to_owned(),
            name: name.to_owned(),
        })
    }

    fn directory(&self, class: &str, root: &str, name: &str) -> Result<PathBuf, Failure> {
        let root = self
            .policy
            .get(root)
            .and_then(Value::as_str)
            .ok_or_else(|| {
                Failure::policy(format!("the policy class {class} names no {root} root"))
            })?;
        self.resolve(root, name)
    }
}

pub(super) fn run(
    call: &Call<'_>,
    turns: &Turns,
    operation: &Operation,
    args: &Value,
) -> Result<Value, Failure> {
    let policy = call.product.classes.get(&operation.class).ok_or_else(|| {
        Failure::policy(format!(
            "the product {} is not granted the policy class {} of {}",
            call.product_id, operation.class, operation.name
        ))
    })?;
    let args = if args.is_null() {
        Value::Object(Default::default())
    } else {
        args.clone()
    };
    let call = OperationCall { call, policy };
    match operation.access_of(&args)? {
        Access::Host => {
            let _agent = turns.agent();
            (operation.handler)(&call, args)
        }
        Access::Home { root, name, beside } => {
            let directories = iter::once((root, name))
                .chain(beside)
                .map(|(root, name)| call.directory(&operation.class, &root, &name))
                .collect::<Result<Vec<_>, _>>()?;
            let _turn = turns.take(directories.into_iter().map(Object::Directory));
            (operation.handler)(&call, args)
        }
    }
}
