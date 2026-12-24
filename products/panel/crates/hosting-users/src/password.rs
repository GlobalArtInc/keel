use keel::prelude::*;
use keel::sdk::sea_orm::{EntityTrait, QuerySelect};

use crate::edit::{NO_SIGN_IN, VALUES};
use crate::form::{PASSWORD_SET, renamed};
use crate::functions::MANAGE;
use crate::rows::{masks, shown};
use crate::{FEATURE, user};

pub(crate) const PASSWORD: &str = "hosting.user.password";

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(crate = "keel::sdk::serde")]
#[schemars(crate = "keel::sdk::schemars")]
struct UserPassword {
    id: Id,
    #[schemars(extend("x-keel" = json!({ "secret": true }), "x-ui" = json!({ "control": "password", "generate": true, "help": "hosting.user.hint.newPassword", "helpFrom": "newPasswordHint" })))]
    password: Secret,
}

pub(crate) fn password() -> FunctionDef {
    function::<UserPassword, user::Model>(PASSWORD)
        .kind(Kind::Form)
        .access(Level::User, MANAGE)
        .feature(FEATURE)
        .owned::<user::Entity>()
        .ui(Form::new("hosting.user.changePassword.title")
            .read(VALUES)
            .page("password", ["password"])
            .note_after("hosting.user.hint.passwordChange")
            .submit("hosting.user.changePassword.submit"))
        .handler(|call: Call<UserPassword>| async move {
            let params = call.params();
            let tx = call.tx()?;
            let row = user::Entity::find_by_id(params.id.to_string())
                .lock_exclusive()
                .one(tx)
                .await?
                .ok_or_else(|| KeelError::not_found("keel.error.not_found"))?;
            let Some(principal) = row.principal_id.as_deref() else {
                return Err(KeelError::validation(NO_SIGN_IN).field("password"));
            };
            call.invoke(
                PASSWORD_SET,
                json!({ "principal": principal, "password": params.password.expose() }),
            )
            .await
            .map_err(|error| renamed(error, &[("principal", "password")]))?;
            Ok(shown(row, masks(&call).await?))
        })
}
