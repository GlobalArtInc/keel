use std::collections::BTreeMap;

use keel::prelude::*;
use keel::sdk::serde_json;
use keel::sdk::system::SecretCipher;

use crate::advance::Stack;
use crate::entity::{Options, app};
use crate::manifest::{App, AppFile, Origin, Variable};
use crate::shelf::Shelf;

const REVISION_GONE: &str = "containers.app.error.revision_gone";
const UNREADABLE: &str = "containers.app.error.answer";

pub(crate) fn described(shelf: &Shelf, row: &app::Model, cipher: &dyn SecretCipher) -> Result<App> {
    if let Some(sealed) = &row.kept_sealed {
        let plain = cipher.open(sealed)?;
        return serde_json::from_slice(&plain).map_err(|_| KeelError::internal(UNREADABLE));
    }
    shelf
        .of_revision(&row.app, row.revision)
        .cloned()
        .ok_or_else(|| KeelError::conflict(REVISION_GONE).param("name", row.name.as_str()))
}

pub(crate) fn sealed(app: &App, cipher: &dyn SecretCipher) -> Result<String> {
    cipher.seal(&serde_json::to_vec(app)?)
}

pub(crate) fn as_it_ran(app: App, row: &app::Model, options: &Options, stack: Stack) -> App {
    if Some(stack.revision) == row.stack_revision {
        return app;
    }
    match changed(&app, &options.fields, stack) {
        Ok(changed) => changed,
        Err(name) => {
            tracing::warn!(
                app = row.id,
                name,
                "a secret was added to the stack by hand and cannot be read, the text of the catalogue is kept"
            );
            app
        }
    }
}

fn changed(
    app: &App,
    fields: &BTreeMap<String, String>,
    stack: Stack,
) -> std::result::Result<App, String> {
    let mut variables = BTreeMap::new();
    for one in stack.variables {
        let known = app.variables.get(&one.name);
        let variable = match (known, one.value) {
            (Some(known), None) => known.clone(),
            (Some(known), Some(value)) if is_as_told(known, &value, fields) => known.clone(),
            (_, Some(value)) => Variable {
                origin: Origin::Given { value },
                setup_only: false,
            },
            (None, None) => return Err(one.name),
        };
        variables.insert(one.name, variable);
    }
    let mut files = Vec::with_capacity(stack.files.len());
    for file in stack.files {
        files.push(AppFile {
            content: file.content.ok_or_else(|| file.name.clone())?,
            name: file.name,
            setup_only: false,
        });
    }
    Ok(App {
        variables,
        files,
        compose: stack.applied_file.unwrap_or(stack.file),
        ..app.clone()
    })
}

fn is_as_told(known: &Variable, value: &str, fields: &BTreeMap<String, String>) -> bool {
    match &known.origin {
        Origin::Domain | Origin::Port => true,
        Origin::Field { field } => fields.get(field).is_some_and(|told| told == value),
        Origin::Given { value: given } => given == value,
        Origin::Generated { .. } => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shipped::catalog;

    fn gitea() -> App {
        let mut apps = catalog().apps.into_iter();
        apps.find(|app| app.id == "gitea").expect("the application")
    }

    fn stack(variables: Value, files: Value) -> Stack {
        let stack = json!({
            "revision": 7, "error": null, "applied": true, "file": "a draft",
            "appliedFile": "what ran", "operation": null, "canDelete": false, "volumes": [],
            "variables": variables, "files": files,
        });
        serde_json::from_value(stack).expect("a stack")
    }

    #[test]
    fn what_was_changed_by_hand_is_kept_and_a_secret_nobody_can_read_is_not_guessed() {
        let app = gitea();
        let generated = app.variables.iter().find(|(_, one)| one.is_secret());
        let (secret, _) = generated.expect("a generated variable");
        let variables = json!([
            { "name": secret, "value": null },
            { "name": "THEME", "value": "dark" },
        ]);
        let files = json!([{ "name": "app.ini", "content": "a = 1" }]);
        let kept = changed(&app, &BTreeMap::new(), stack(variables, files)).expect("the text");
        assert_eq!(kept.compose, "what ran");
        assert_eq!(kept.variables[secret], app.variables[secret]);
        let theme = Origin::Given {
            value: "dark".to_owned(),
        };
        assert_eq!(kept.variables["THEME"].origin, theme);
        assert_eq!(kept.files[0].content, "a = 1");

        let variables = json!([{ "name": "TOKEN", "value": null }]);
        let refused = changed(&app, &BTreeMap::new(), stack(variables, json!([])));
        assert_eq!(refused.err().as_deref(), Some("TOKEN"));
    }

    #[test]
    fn a_kept_description_is_read_back_as_it_was() {
        let app = gitea();
        let text = serde_json::to_vec(&app).expect("the description");
        let read: App = serde_json::from_slice(&text).expect("the description");
        assert_eq!(read, app);
    }
}
