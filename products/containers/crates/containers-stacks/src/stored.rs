use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::sea_orm::sea_query::OnConflict;
use keel::sdk::sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set};
use keel::sdk::serde_json;
use keel::sdk::system::SecretCipher;
use keel_containers_compose::Variable;

use crate::check::Text;
use crate::entity::{file, stack, variable};
use crate::given::{Fate, SET_LIMIT, Taken};

pub(crate) const ERROR_STORED: &str = "containers.stack.error.stored";
const SEALED_LIMIT: usize = 16 * SET_LIMIT;

#[derive(Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Snapshot {
    pub(crate) file: String,
    pub(crate) variables: Vec<SnapshotVariable>,
    pub(crate) files: Vec<SnapshotFile>,
    #[serde(default)]
    pub(crate) services: BTreeMap<String, Placed>,
}

#[derive(Deserialize, Serialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct Placed {
    pub(crate) mark: String,
    pub(crate) engine_id: Option<String>,
    #[serde(default)]
    pub(crate) is_in_doubt: bool,
}

#[derive(Deserialize, PartialEq, Eq, Serialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct SnapshotVariable {
    pub(crate) name: String,
    pub(crate) value: String,
    pub(crate) secret: bool,
}

#[derive(Deserialize, PartialEq, Eq, Serialize)]
#[serde(crate = "keel::sdk::serde")]
pub(crate) struct SnapshotFile {
    pub(crate) name: String,
    pub(crate) sha256: String,
    pub(crate) secret: bool,
    pub(crate) content: Option<String>,
}

impl Snapshot {
    pub(crate) fn opened(cipher: &dyn SecretCipher, sealed: &str) -> Result<Self> {
        if sealed.len() > SEALED_LIMIT {
            return Err(KeelError::internal(ERROR_STORED));
        }
        let snapshot: Self = serde_json::from_slice(&cipher.open(sealed)?)
            .map_err(|_| KeelError::internal(ERROR_STORED))?;
        if snapshot.size() > SET_LIMIT {
            return Err(KeelError::internal(ERROR_STORED));
        }
        Ok(snapshot)
    }

    pub(crate) fn sealed(&self, cipher: &dyn SecretCipher) -> Result<String> {
        cipher.seal(&serde_json::to_vec(self)?)
    }

    pub(crate) fn is_like(&self, other: &Self) -> bool {
        let marks = |snapshot: &Self| -> Vec<(String, String)> {
            let services = snapshot.services.iter();
            services
                .map(|(service, placed)| (service.clone(), placed.mark.clone()))
                .collect()
        };
        self.file == other.file
            && self.variables == other.variables
            && self.files == other.files
            && marks(self) == marks(other)
    }

    fn size(&self) -> usize {
        let values = self.variables.iter().map(|variable| variable.value.len());
        let contents = self.files.iter().filter_map(|file| file.content.as_ref());
        self.file.len() + values.chain(contents.map(String::len)).sum::<usize>()
    }
}

pub(crate) struct HeldFile {
    pub(crate) name: String,
    pub(crate) content: Vec<u8>,
    pub(crate) secret: bool,
}

pub(crate) struct Stored {
    pub(crate) variables: Vec<variable::Model>,
    pub(crate) files: Vec<file::Model>,
    cipher: Arc<dyn SecretCipher>,
}

impl Stored {
    pub(crate) fn nothing(cipher: Arc<dyn SecretCipher>) -> Self {
        Self {
            variables: Vec::new(),
            files: Vec::new(),
            cipher,
        }
    }

    pub(crate) async fn load(db: &Db, stack: &str, cipher: Arc<dyn SecretCipher>) -> Result<Self> {
        let variables = variable::Entity::find()
            .filter(variable::Column::StackId.eq(stack))
            .order_by_asc(variable::Column::Name)
            .all(db)
            .await?;
        let files = file::Entity::find()
            .filter(file::Column::StackId.eq(stack))
            .order_by_asc(file::Column::Name)
            .all(db)
            .await?;
        Ok(Self {
            variables,
            files,
            cipher,
        })
    }

    pub(crate) fn variable(&self, name: &str) -> Option<&variable::Model> {
        self.variables.iter().find(|row| row.name == name)
    }

    pub(crate) fn file(&self, name: &str) -> Option<&file::Model> {
        self.files.iter().find(|row| row.name == name)
    }

    pub(crate) fn value(&self, row: &variable::Model) -> Result<String> {
        match (&row.value, &row.sealed) {
            (Some(value), None) => Ok(value.clone()),
            (None, Some(sealed)) => text(self.cipher.open(sealed)?),
            _ => Err(KeelError::internal(ERROR_STORED)),
        }
    }

    pub(crate) fn content(&self, row: &file::Model) -> Result<Vec<u8>> {
        if row.secret {
            self.cipher.open(&text(row.content.clone())?)
        } else {
            Ok(row.content.clone())
        }
    }

    pub(crate) fn applied(&self, row: &stack::Model) -> Result<Option<Snapshot>> {
        let sealed = row.applied_sealed.as_deref();
        let opened = sealed.map(|sealed| Snapshot::opened(self.cipher.as_ref(), sealed));
        opened.transpose()
    }

    pub(crate) fn text(&self, row: &stack::Model) -> Result<Text> {
        let variables = self.variables.iter().map(|variable| {
            Ok(Variable {
                name: variable.name.clone(),
                value: self.value(variable)?,
                secret: variable.sealed.is_some(),
            })
        });
        let files = self.files.iter().map(|file| {
            Ok(HeldFile {
                name: file.name.clone(),
                content: self.content(file)?,
                secret: file.secret,
            })
        });
        Ok(Text {
            name: row.name.clone(),
            text: row.file.clone(),
            variables: variables.collect::<Result<_>>()?,
            files: files.collect::<Result<_>>()?,
        })
    }
}

pub(crate) fn text(bytes: Vec<u8>) -> Result<String> {
    String::from_utf8(bytes).map_err(|_| KeelError::internal(ERROR_STORED))
}

pub(crate) async fn write_variables(
    db: &Db,
    stack: &str,
    given: &[Taken<Variable>],
    cipher: &dyn SecretCipher,
) -> Result<()> {
    let names = given.iter().map(|taken| taken.item.name.as_str());
    variable::Entity::delete_many()
        .filter(variable::Column::StackId.eq(stack))
        .filter(variable::Column::Name.is_not_in(names))
        .exec(db)
        .await?;
    let rows = given
        .iter()
        .filter(|taken| taken.fate != Fate::Kept)
        .map(|Taken { item, .. }| {
            let (value, sealed) = if item.secret {
                (None, Some(cipher.seal(item.value.as_bytes())?))
            } else {
                (Some(item.value.clone()), None)
            };
            Ok(variable::ActiveModel {
                id: Set(Id::generate().to_string()),
                stack_id: Set(stack.to_owned()),
                name: Set(item.name.clone()),
                value: Set(value),
                sealed: Set(sealed),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    if rows.is_empty() {
        return Ok(());
    }
    let mut again = OnConflict::columns([variable::Column::StackId, variable::Column::Name]);
    again.update_columns([variable::Column::Value, variable::Column::Sealed]);
    variable::Entity::insert_many(rows)
        .on_conflict(again)
        .exec_without_returning(db)
        .await?;
    Ok(())
}

pub(crate) async fn write_files(
    db: &Db,
    stack: &str,
    given: &[Taken<HeldFile>],
    cipher: &dyn SecretCipher,
) -> Result<()> {
    let names = given.iter().map(|taken| taken.item.name.as_str());
    file::Entity::delete_many()
        .filter(file::Column::StackId.eq(stack))
        .filter(file::Column::Name.is_not_in(names))
        .exec(db)
        .await?;
    let rows = given
        .iter()
        .filter(|taken| taken.fate != Fate::Kept)
        .map(|Taken { item, .. }| {
            let content = if item.secret {
                cipher.seal(&item.content)?.into_bytes()
            } else {
                item.content.clone()
            };
            let size = i64::try_from(item.content.len())
                .map_err(|error| KeelError::internal(ERROR_STORED).source(error))?;
            Ok(file::ActiveModel {
                id: Set(Id::generate().to_string()),
                stack_id: Set(stack.to_owned()),
                name: Set(item.name.clone()),
                content: Set(content),
                size: Set(size),
                mark: Set(None),
                secret: Set(item.secret),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    if rows.is_empty() {
        return Ok(());
    }
    let mut again = OnConflict::columns([file::Column::StackId, file::Column::Name]);
    again.update_columns([
        file::Column::Content,
        file::Column::Size,
        file::Column::Mark,
        file::Column::Secret,
    ]);
    file::Entity::insert_many(rows)
        .on_conflict(again)
        .exec_without_returning(db)
        .await?;
    Ok(())
}
