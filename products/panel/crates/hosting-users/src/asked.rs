use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use keel::prelude::*;

const KEPT: Duration = Duration::from_secs(300);

type Key = (String, Id, String);

#[derive(Default)]
pub(crate) struct Asked {
    answers: Mutex<HashMap<Key, Instant>>,
}

impl Asked {
    pub(crate) fn note<P>(&self, call: &Call<P>, subject: &str) {
        let now = Instant::now();
        let mut answers = self.answers.lock().unwrap_or_else(PoisonError::into_inner);
        answers.retain(|_, at| now.duration_since(*at) < KEPT);
        answers.insert(key(call, subject), now);
    }

    pub(crate) fn take<P>(&self, call: &Call<P>, subject: &str) -> bool {
        let now = Instant::now();
        self.answers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&key(call, subject))
            .is_some_and(|at| now.duration_since(at) < KEPT)
    }
}

pub(crate) fn named(name: &str) -> String {
    format!("name:{name}")
}

pub(crate) fn row(id: &str) -> String {
    format!("row:{id}")
}

pub(crate) fn absent(id: &str) -> String {
    format!("absent:{id}")
}

fn key<P>(call: &Call<P>, subject: &str) -> Key {
    (
        call.request_id().to_owned(),
        call.principal().id,
        subject.to_owned(),
    )
}
