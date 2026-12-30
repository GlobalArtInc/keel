use std::any::Any;
use std::collections::BTreeMap;
use std::panic::AssertUnwindSafe;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use futures::FutureExt;
use futures::future::{join, join_all, try_join_all};
use keel_sdk::{Clock, KeelError};
use keel_types::{
    BootShortcut, BootWidget, Choice, Choices, Column, ColumnFilter, ColumnType, Descriptor,
    Envelope, ErrorCode, FieldError, HomeBody, HomeCard, HomeLine, HomePayload, HomePoint,
    HomeQuery, HomeRange, HomeState, Kind, Level, ListQuery, Mode, Page, Principal, StatValue,
    WidgetKind, WidgetSeries,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use tokio::sync::Semaphore;
use tokio::time::{Instant, timeout_at};

use crate::boot;
use crate::clock::SystemClock;
use crate::dispatcher::{CallOptions, Dispatcher, Reply};
use crate::http::Projection;
use crate::registry::Registry;

pub(crate) const PATIENCE: Duration = Duration::from_millis(1500);
const CALLS: usize = 6;
const SERIES: &str = "stats.series";
const SPARKLINE_DAYS: i64 = 7;
const DEFAULT_LIMIT: u32 = 5;
const LABELS_BATCH: usize = 100;
const DATA: &[Kind] = &[Kind::Get, Kind::List];
const LABELS: &[Kind] = &[Kind::Options];

#[derive(Deserialize)]
struct Series {
    unit: String,
    points: Vec<HomePoint>,
}

#[derive(Debug, thiserror::Error)]
enum Miss {
    #[error("the home did not wait for the answer")]
    Late,
    #[error(transparent)]
    Refused(#[from] KeelError),
}

struct Reader<'a> {
    dispatcher: &'a Dispatcher,
    principal: &'a Principal,
    options: CallOptions,
    calls: Semaphore,
    now: DateTime<Utc>,
    until: Option<Instant>,
}

pub(crate) async fn payload(
    dispatcher: &Dispatcher,
    principal: &Principal,
    options: CallOptions,
    query: &HomeQuery,
    until: Instant,
) -> Result<HomePayload, KeelError> {
    let registry = dispatcher.registry();
    let (widgets, shortcuts) = offered(registry, dispatcher, principal).await?;
    admit(query, &widgets, &shortcuts)?;
    let asked = |name: &str| {
        query
            .only
            .as_ref()
            .is_none_or(|only| only.iter().any(|only| only == name))
    };
    let projection = Projection::new(registry, principal);
    let mut cards = Vec::new();
    for widget in widgets.iter().filter(|widget| asked(&widget.func)) {
        let function = registry.function(&widget.func).ok_or_else(|| {
            KeelError::internal("keel.error.function_not_found")
                .param("function", widget.func.as_str())
        })?;
        cards.push((widget, projection.project(function)));
    }
    let clock = registry.services().get::<dyn Clock>();
    let reader = Reader {
        dispatcher,
        principal,
        options,
        calls: Semaphore::new(CALLS),
        now: clock.map_or_else(|| SystemClock.now(), |clock| clock.now()),
        until: (!query.wait).then_some(until),
    };
    let states = join_all(cards.iter().map(|(widget, descriptor)| {
        let range = query.ranges.get(&widget.func).copied().unwrap_or_default();
        reader.state(widget, descriptor, range)
    }));
    let badges = join_all(
        shortcuts
            .iter()
            .filter(|shortcut| !shortcut.hidden && asked(&shortcut.screen))
            .filter_map(|shortcut| Some((shortcut, shortcut.badge.as_deref()?)))
            .map(async |(shortcut, func)| {
                Some((shortcut.screen.clone(), reader.badge(func).await?))
            }),
    );
    let (badges, states) = join(badges, states).await;
    let mut payload = HomePayload {
        cards: Vec::new(),
        badges: badges.into_iter().flatten().collect(),
        descriptors: Vec::new(),
    };
    for ((widget, descriptor), state) in cards.into_iter().zip(states) {
        payload.cards.push(HomeCard {
            func: widget.func.clone(),
            title: widget.title.clone().unwrap_or_else(|| title(&descriptor)),
            target: target(registry, &projection, widget, &descriptor),
            state,
        });
        if query.descriptors {
            payload.descriptors.push(descriptor);
        }
    }
    Ok(payload)
}

async fn offered(
    registry: &Registry,
    dispatcher: &Dispatcher,
    principal: &Principal,
) -> Result<(Vec<BootWidget>, Vec<BootShortcut>), KeelError> {
    if principal.level == Level::Guest {
        return Ok((Vec::new(), Vec::new()));
    }
    let layout = boot::layout(registry, dispatcher.db(), principal).await?;
    Ok((
        boot::dashboard(registry, principal, &layout),
        boot::shortcuts(registry, principal, &layout),
    ))
}

fn admit(
    query: &HomeQuery,
    widgets: &[BootWidget],
    shortcuts: &[BootShortcut],
) -> Result<(), KeelError> {
    let refusal = |path: String, name: &str| FieldError {
        path,
        code: Some("keel.error.function_not_found".to_owned()),
        key: Some("keel.error.function_not_found".to_owned()),
        params: Map::from_iter([("function".to_owned(), json!(name))]),
    };
    let mut fields = Vec::new();
    for (index, name) in query.only.iter().flatten().enumerate() {
        let known = widgets.iter().any(|widget| widget.func == *name)
            || shortcuts.iter().any(|shortcut| shortcut.screen == *name);
        if !known {
            fields.push(refusal(format!("only[{index}]"), name));
        }
    }
    for name in query.ranges.keys() {
        let known = widgets
            .iter()
            .any(|widget| widget.kind == WidgetKind::Chart && widget.func == *name);
        if !known {
            fields.push(refusal(format!("ranges.{name}"), name));
        }
    }
    if fields.is_empty() {
        return Ok(());
    }
    Err(KeelError::new(ErrorCode::Validation).fields(fields))
}

fn title(descriptor: &Descriptor) -> String {
    descriptor
        .ui
        .as_ref()
        .map_or(&descriptor.name, |ui| &ui.title)
        .clone()
}

fn target(
    registry: &Registry,
    projection: &Projection<'_>,
    widget: &BootWidget,
    own: &Descriptor,
) -> String {
    widget
        .screen
        .as_deref()
        .and_then(|screen| registry.function(screen))
        .filter(|function| projection.admit(function).is_ok())
        .map_or_else(|| title(own), |function| title(function.descriptor()))
}

fn window(range: HomeRange) -> (i64, &'static str) {
    match range {
        HomeRange::Today => (1, "raw"),
        HomeRange::Week => (7, "hour"),
        HomeRange::Month => (30, "hour"),
    }
}

fn remote_of(column: &Column) -> Option<&str> {
    match &column.filter {
        Some(ColumnFilter::Remote { remote, .. })
            if column.kind == ColumnType::Text && column.edit.is_none() =>
        {
            Some(remote)
        }
        _ => None,
    }
}

fn values_of<'a>(descriptor: &'a Descriptor, rows: &'a [Value]) -> BTreeMap<&'a str, Vec<&'a str>> {
    let mut wanted: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for column in descriptor.ui.iter().flat_map(|ui| &ui.columns) {
        let Some(remote) = remote_of(column) else {
            continue;
        };
        for row in rows {
            let Some(value) = row.get(&column.key).and_then(Value::as_str) else {
                continue;
            };
            let values = wanted.entry(remote).or_default();
            if !value.is_empty() && !values.contains(&value) {
                values.push(value);
            }
        }
    }
    wanted.retain(|_, values| !values.is_empty());
    wanted
}

impl Reader<'_> {
    async fn state(
        &self,
        widget: &BootWidget,
        descriptor: &Descriptor,
        range: HomeRange,
    ) -> HomeState {
        if widget.hidden {
            return HomeState::Hidden;
        }
        match self.body(widget, descriptor, range).await {
            Ok(body) => HomeState::Ready { body },
            Err(Miss::Late) => HomeState::Late,
            Err(Miss::Refused(error)) => {
                let mut error = error.to_call_error();
                error.request_id = self.options.request_id.clone();
                HomeState::Failed { error }
            }
        }
    }

    async fn body(
        &self,
        widget: &BootWidget,
        descriptor: &Descriptor,
        range: HomeRange,
    ) -> Result<HomeBody, Miss> {
        match widget.kind {
            WidgetKind::Stat => {
                let stat: StatValue = self.read(&widget.func, json!({}), DATA).await?;
                let points = self.sparkline(&stat).await;
                Ok(HomeBody::Stat { stat, points })
            }
            WidgetKind::Props => Ok(HomeBody::Props {
                data: self.read(&widget.func, json!({}), DATA).await?,
            }),
            WidgetKind::List => self.list(widget, descriptor).await,
            WidgetKind::Chart => {
                let series = widget.query.iter().flat_map(|query| &query.series);
                let lines =
                    try_join_all(series.map(|series| self.line(&widget.func, series, range)))
                        .await?;
                Ok(HomeBody::Chart { range, lines })
            }
            WidgetKind::Offer => Ok(HomeBody::Offer {
                offer: self.read(&widget.func, json!({}), DATA).await?,
            }),
        }
    }

    async fn sparkline(&self, stat: &StatValue) -> Vec<f64> {
        let Some(key) = &stat.series else {
            return Vec::new();
        };
        let mut params = json!({
            "key": key,
            "from": self.now - TimeDelta::days(SPARKLINE_DAYS),
            "to": self.now,
            "resolution": "hour",
        });
        if let Some(subject) = stat.subject {
            params["subject"] = json!(subject);
        }
        match self.read::<Series>(SERIES, params, DATA).await {
            Ok(series) => series.points.into_iter().map(|point| point.value).collect(),
            Err(error) => {
                tracing::debug!(series = %key, error = %error, "a sparkline is not drawn");
                Vec::new()
            }
        }
    }

    async fn line(
        &self,
        func: &str,
        series: &WidgetSeries,
        range: HomeRange,
    ) -> Result<HomeLine, Miss> {
        let (days, resolution) = window(range);
        let params = json!({
            "key": series.key,
            "from": self.now - TimeDelta::days(days),
            "to": self.now,
            "resolution": resolution,
        });
        let answer: Series = self.read(func, params, DATA).await?;
        Ok(HomeLine {
            key: series.key.clone(),
            label: series.label.clone(),
            unit: answer.unit,
            points: answer.points,
        })
    }

    async fn list(&self, widget: &BootWidget, descriptor: &Descriptor) -> Result<HomeBody, Miss> {
        let query = ListQuery {
            page_size: widget
                .limit
                .filter(|limit| *limit > 0)
                .unwrap_or(DEFAULT_LIMIT),
            filters: widget
                .query
                .as_ref()
                .map(|query| query.filters.clone())
                .unwrap_or_default(),
            ..ListQuery::default()
        };
        let params = serde_json::to_value(query).map_err(KeelError::from)?;
        let page: Page<Value> = self.read(&widget.func, params, DATA).await?;
        let labels = join_all(values_of(descriptor, &page.data).into_iter().map(
            async |(func, values)| {
                let batches = values
                    .chunks(LABELS_BATCH)
                    .map(|batch| self.choices(func, batch));
                let choices = join_all(batches).await.into_iter().flatten().collect();
                (func.to_owned(), choices)
            },
        ))
        .await
        .into_iter()
        .collect();
        Ok(HomeBody::List { page, labels })
    }

    async fn choices(&self, func: &str, values: &[&str]) -> Vec<Choice> {
        let params = json!({ "values": values });
        match self.read::<Choices>(func, params, LABELS).await {
            Ok(choices) => choices
                .data
                .into_iter()
                .filter(|choice| !choice.label.is_empty() && values.contains(&&*choice.value))
                .collect(),
            Err(error) => {
                tracing::debug!(function = func, error = %error, "labels are not resolved");
                Vec::new()
            }
        }
    }

    async fn badge(&self, func: &str) -> Option<String> {
        match self.read::<Value>(func, json!({}), DATA).await {
            Ok(answer) => answer
                .get("text")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_owned),
            Err(error) => {
                tracing::debug!(function = func, error = %error, "a badge is not shown");
                None
            }
        }
    }

    async fn read<T: DeserializeOwned>(
        &self,
        func: &str,
        params: Value,
        kinds: &[Kind],
    ) -> Result<T, Miss> {
        if let Some(function) = self.dispatcher.registry().function(func)
            && (function.def().mode() != Mode::Read || !kinds.contains(&function.def().kind()))
        {
            return Err(KeelError::validation("keel.error.method_not_allowed")
                .param("function", func)
                .param("allowed", "POST")
                .into());
        }
        let call = AssertUnwindSafe(self.call(func, params)).catch_unwind();
        let caught = match self.until {
            Some(until) => timeout_at(until, call).await.map_err(|_| Miss::Late)?,
            None => call.await,
        };
        let reply = caught.map_err(|panic| {
            let request_id = self.options.request_id.as_deref();
            tracing::error!(
                function = func,
                request_id,
                reason = reason(&*panic),
                "a read of the home panicked"
            );
            KeelError::internal("keel.error.internal")
        })??;
        match reply.envelope {
            Envelope::Ok { data, .. } => serde_json::from_value(data).map_err(|error| {
                tracing::error!(function = func, error = %error, "a home card cannot read the answer");
                KeelError::from(error).into()
            }),
            Envelope::Err { error } => Err(KeelError::from(error).into()),
        }
    }

    async fn call(&self, func: &str, params: Value) -> Result<Reply, Miss> {
        let _permit = self
            .calls
            .acquire()
            .await
            .map_err(|error| KeelError::unavailable("keel.error.unavailable").source(error))?;
        if self.until.is_some_and(|until| Instant::now() >= until) {
            return Err(Miss::Late);
        }
        Ok(self
            .dispatcher
            .call(self.principal.clone(), func, params, self.options.clone())
            .await)
    }
}

pub(crate) fn reason(panic: &(dyn Any + Send)) -> &str {
    panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("the panic carries no text")
}
