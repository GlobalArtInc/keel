use std::borrow::Cow;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

use super::{Call, Dest, Jobs};
use crate::policy::Product;
use crate::protocol::{ERROR_IO, Failure};

type Handler = dyn Fn(&OperationCall<'_>, Value) -> Result<Value, Failure> + Send + Sync;
type Accessor = dyn Fn(&Value) -> Result<Access, Failure> + Send + Sync;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Host,
    Object(String),
}

pub struct Operation {
    name: String,
    class: String,
    access: Box<Accessor>,
    limit: Option<Duration>,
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
            limit: None,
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

    pub fn answers_within(mut self, limit: Duration) -> Self {
        self.limit = Some(limit);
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

    pub(super) fn access_of(&self, args: &Value) -> Result<Access, Failure> {
        let args = given(args);
        catch_unwind(AssertUnwindSafe(|| (self.access)(&args))).unwrap_or_else(|_| {
            Err(Failure::new(
                ERROR_IO,
                format!(
                    "{} panicked while it named the object it changes",
                    self.name
                ),
            ))
        })
    }

    pub(super) fn granted<'a>(
        &self,
        product: &'a Product,
        product_id: &str,
    ) -> Result<&'a Value, Failure> {
        product.classes.get(&self.class).ok_or_else(|| {
            Failure::policy(format!(
                "the product {product_id} is not granted the policy class {} of {}",
                self.class, self.name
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

    pub fn resolve(&self, root: &str, name: &str) -> Result<PathBuf, Failure> {
        self.call.resolve(&Dest {
            root: root.to_owned(),
            name: name.to_owned(),
        })
    }

    pub fn jobs(&self) -> Jobs<'_> {
        Jobs::of(self.call)
    }
}

pub(super) fn run(call: &Call<'_>, operation: &Operation, args: &Value) -> Result<Value, Failure> {
    let policy = operation.granted(call.product, call.product_id)?;
    (operation.handler)(&OperationCall { call, policy }, given(args).into_owned())
}

fn given(args: &Value) -> Cow<'_, Value> {
    if args.is_null() {
        Cow::Owned(Value::Object(Default::default()))
    } else {
        Cow::Borrowed(args)
    }
}
