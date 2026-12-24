use std::sync::{Arc, LazyLock};

use axum::Json;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use keel_sdk::KeelError;
use keel_types::HomeQuery;
use tokio::time::Instant;

use super::Shared;
use super::auth::Caller;
use super::call;
use super::live::Live;
use super::reply;
use crate::dispatcher::{ParamsValidator, SchemaError};
use crate::home;

static QUERY: LazyLock<Result<ParamsValidator, SchemaError>> =
    LazyLock::new(|| ParamsValidator::of::<HomeQuery>("home"));

pub(super) async fn serve(
    State(state): State<Arc<Shared>>,
    live: Live,
    caller: Caller,
    Query(pairs): Query<Vec<(String, String)>>,
    headers: HeaderMap,
) -> Response {
    let until = Instant::now() + state.options.home_patience;
    let Caller {
        request_id,
        principal,
        client,
        zone,
    } = caller;
    let options = call::options(&headers, &request_id, client, zone);
    let answer = match query(pairs) {
        Ok(query) => home::payload(&live.dispatcher, &principal, options, &query, until).await,
        Err(error) => Err(error),
    };
    let mut response = match answer {
        Ok(payload) => Json(payload).into_response(),
        Err(error) => reply::error(error, &request_id),
    };
    call::versioned(&state, &live, &principal, &mut response).await;
    reply::uncached(response)
}

fn query(pairs: Vec<(String, String)>) -> Result<HomeQuery, KeelError> {
    let params = call::from_query(pairs)?;
    match &*QUERY {
        Ok(validator) => validator.validate(&params)?,
        Err(error) => return Err(KeelError::internal("keel.error.internal").source(error)),
    }
    Ok(serde_json::from_value(params)?)
}
