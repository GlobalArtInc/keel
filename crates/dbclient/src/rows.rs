use std::pin::pin;

use keel_sdk::futures::{Stream, TryStreamExt};
use keel_sdk::{KeelError, Result};

use crate::error::{self, SERVER};

pub(crate) const CEILING: usize = 100_000;

pub(crate) async fn capped<T, S, F>(rows: S, fail: F) -> Result<Vec<T>>
where
    S: Stream<Item = std::result::Result<T, sqlx::Error>>,
    F: Fn(sqlx::Error) -> KeelError,
{
    let mut rows = pin!(rows);
    let mut read = Vec::new();
    while let Some(row) = rows.try_next().await.map_err(&fail)? {
        if read.len() == CEILING {
            return Err(error::failure(
                SERVER,
                format!("the server listed more than {CEILING} rows"),
            ));
        }
        read.push(row);
    }
    Ok(read)
}

#[cfg(test)]
mod tests {
    use keel_sdk::futures::stream;

    use super::*;
    use crate::error::Reveal;

    fn fail(source: sqlx::Error) -> KeelError {
        error::sqlx(source, Reveal::Nothing)
    }

    #[tokio::test]
    async fn a_list_is_read_up_to_the_ceiling_and_one_row_more_is_an_error() {
        let full = stream::iter((0..CEILING).map(Ok::<usize, sqlx::Error>));
        assert_eq!(capped(full, fail).await.unwrap().len(), CEILING);
        let over = stream::iter((0..=CEILING).map(Ok::<usize, sqlx::Error>));
        assert_eq!(capped(over, fail).await.unwrap_err().key(), SERVER);
        let broken = stream::iter([Ok(1), Err(sqlx::Error::RowNotFound)]);
        assert_eq!(
            capped(broken, fail).await.unwrap_err().key(),
            "dbclient.error.not_found"
        );
    }
}
