use super::Shape;
use crate::name::postgres_identifier as ident;

const READ_ALL_DATA: u32 = 14;
const INHERIT_IN_A_GRANT: u32 = 16;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Closed {
    pub count: u64,
    pub names: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LargeObjects {
    pub owner: String,
    pub count: u64,
    pub grantable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Readable {
    pub login: String,
    pub database: String,
    pub major: u32,
    pub size_bytes: Option<u64>,
    pub connect: bool,
    pub tables: Closed,
    pub sequences: Closed,
    pub schemas: Closed,
    pub guarded: Closed,
    pub large_objects: Vec<LargeObjects>,
    pub untrusted_extensions: Vec<String>,
    pub shape: Option<Shape>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lack {
    Connect,
    Objects,
    RowSecurity,
    LargeObjects,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Remedy {
    Command { lack: Lack, sql: String },
    ByHand { lack: Lack, names: Vec<String> },
}

impl Readable {
    pub fn is_complete(&self) -> bool {
        self.connect
            && [&self.tables, &self.sequences, &self.schemas, &self.guarded]
                .iter()
                .all(|closed| closed.count == 0)
    }

    pub fn remedies(&self) -> Vec<Remedy> {
        let login = ident(&self.login);
        let mut remedies = Vec::new();
        if !self.connect {
            remedies.push(Remedy::Command {
                lack: Lack::Connect,
                sql: format!(
                    "GRANT CONNECT ON DATABASE {} TO {login};",
                    ident(&self.database)
                ),
            });
        }
        let objects = [&self.tables, &self.sequences, &self.schemas];
        if objects.iter().any(|closed| closed.count > 0) {
            remedies.push(if self.major >= READ_ALL_DATA {
                Remedy::Command {
                    lack: Lack::Objects,
                    sql: format!("GRANT pg_read_all_data TO {login};"),
                }
            } else {
                Remedy::ByHand {
                    lack: Lack::Objects,
                    names: objects
                        .iter()
                        .flat_map(|closed| closed.names.iter().cloned())
                        .collect(),
                }
            });
        }
        if self.guarded.count > 0 {
            remedies.push(Remedy::Command {
                lack: Lack::RowSecurity,
                sql: format!("ALTER ROLE {login} BYPASSRLS;"),
            });
        }
        let inherits = if self.major >= INHERIT_IN_A_GRANT {
            " WITH INHERIT TRUE"
        } else {
            ""
        };
        remedies.extend(self.large_objects.iter().map(|held| {
            if held.grantable {
                Remedy::Command {
                    lack: Lack::LargeObjects,
                    sql: format!("GRANT {} TO {login}{inherits};", ident(&held.owner)),
                }
            } else {
                Remedy::ByHand {
                    lack: Lack::LargeObjects,
                    names: vec![held.owner.clone()],
                }
            }
        }));
        remedies
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn closed(names: &[&str]) -> Closed {
        Closed {
            count: names.len() as u64,
            names: names.iter().map(|name| (*name).to_owned()).collect(),
        }
    }

    fn whole() -> Readable {
        Readable {
            login: "keel_panel".to_owned(),
            database: "shop".to_owned(),
            major: 17,
            size_bytes: Some(1),
            connect: true,
            tables: Closed::default(),
            sequences: Closed::default(),
            schemas: Closed::default(),
            guarded: Closed::default(),
            large_objects: Vec::new(),
            untrusted_extensions: Vec::new(),
            shape: None,
        }
    }

    fn command(lack: Lack, sql: &str) -> Remedy {
        Remedy::Command {
            lack,
            sql: sql.to_owned(),
        }
    }

    #[test]
    fn nothing_is_asked_for_a_database_the_login_reads_whole() {
        assert!(whole().is_complete());
        assert!(whole().remedies().is_empty());
    }

    #[test]
    fn every_lack_has_its_own_command_and_a_quote_in_a_name_stays_in_the_name() {
        let lacking = Readable {
            login: "pa\"nel".to_owned(),
            database: "sh\"op".to_owned(),
            connect: false,
            sequences: closed(&["public.orders_id_seq"]),
            guarded: closed(&["public.notes"]),
            large_objects: vec![LargeObjects {
                owner: "x\" TO postgres; --".to_owned(),
                count: 3,
                grantable: true,
            }],
            ..whole()
        };
        assert!(!lacking.is_complete());
        assert_eq!(
            lacking.remedies(),
            [
                command(
                    Lack::Connect,
                    "GRANT CONNECT ON DATABASE \"sh\"\"op\" TO \"pa\"\"nel\";"
                ),
                command(Lack::Objects, "GRANT pg_read_all_data TO \"pa\"\"nel\";"),
                command(Lack::RowSecurity, "ALTER ROLE \"pa\"\"nel\" BYPASSRLS;"),
                command(
                    Lack::LargeObjects,
                    "GRANT \"x\"\" TO postgres; --\" TO \"pa\"\"nel\" WITH INHERIT TRUE;"
                ),
            ]
        );
    }

    #[test]
    fn a_membership_that_does_not_inherit_yet_is_made_to_where_a_server_knows_it() {
        for (major, sql) in [
            (15, "GRANT \"shop\" TO \"keel_panel\";"),
            (16, "GRANT \"shop\" TO \"keel_panel\" WITH INHERIT TRUE;"),
        ] {
            let lacking = Readable {
                major,
                large_objects: vec![LargeObjects {
                    owner: "shop".to_owned(),
                    count: 1,
                    grantable: true,
                }],
                ..whole()
            };
            assert_eq!(lacking.remedies(), [command(Lack::LargeObjects, sql)]);
        }
    }

    #[test]
    fn a_privileged_owner_or_an_old_server_gets_names_and_no_command() {
        let lacking = Readable {
            major: 13,
            tables: closed(&["public.orders"]),
            schemas: closed(&["hidden"]),
            large_objects: vec![LargeObjects {
                owner: "postgres".to_owned(),
                count: 1,
                grantable: false,
            }],
            ..whole()
        };
        assert_eq!(
            lacking.remedies(),
            [
                Remedy::ByHand {
                    lack: Lack::Objects,
                    names: vec!["public.orders".to_owned(), "hidden".to_owned()],
                },
                Remedy::ByHand {
                    lack: Lack::LargeObjects,
                    names: vec!["postgres".to_owned()],
                },
            ]
        );
    }
}
