use super::{RESERVED, SESSION, identifier, literal};

pub(super) const DATABASE: &str = "database";
pub(super) const USER: &str = "user";
pub(super) const ROW: &str = "keel-row";
pub(super) const END: &str = "keel-end";
pub(super) const NOT_OURS: &str = "KA001";
pub(super) const TAKEN: &str = "KA002";
pub(super) const MISSING: &str = "KA003";
pub(super) const REFUSED: &str = "KA004";
const OWNED: &str = "`keel_agent`.`owned`";
const SEEDED: &str = "`keel_agent`.`seeded`";
const DELIMITER: &str = "//";
const NO_AUTO_CREATE_USER: &str =
    "SET SESSION sql_mode = CONCAT_WS(',', NULLIF(@@SESSION.sql_mode, ''), 'NO_AUTO_CREATE_USER');";
const CREATE_SCHEMA: &str =
    "CREATE DATABASE IF NOT EXISTS `keel_agent` CHARACTER SET utf8mb4 COLLATE utf8mb4_bin;";
const CREATE_OWNED: &str = "CREATE TABLE IF NOT EXISTS `keel_agent`.`owned` (`kind` VARCHAR(16) NOT NULL, `name` VARCHAR(64) NOT NULL, `host` VARCHAR(255) NOT NULL, `product` VARCHAR(64) NOT NULL, `created_at` DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP, PRIMARY KEY (`kind`, `name`, `host`)) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;";
const CREATE_SEEDED: &str = "CREATE TABLE IF NOT EXISTS `keel_agent`.`seeded` (`product` VARCHAR(64) NOT NULL, `prefix` VARCHAR(64) NOT NULL, `seeded_at` DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP, PRIMARY KEY (`product`)) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;";
const NAME_PATTERN: &str = "'^[a-z0-9_-]{1,64}$'";
const ACCOUNT_TABLES: [&str; 7] = [
    "global_priv",
    "db",
    "tables_priv",
    "columns_priv",
    "procs_priv",
    "proxies_priv",
    "roles_mapping",
];
const DATABASE_TABLES: [&str; 3] = ["tables_priv", "columns_priv", "procs_priv"];
const COPIED_PLUGINS: &str = "('mysql_native_password', 'ed25519')";
const GRANT_OPTION: u64 = 1024;
const SSL_TYPES: [(u8, &str); 2] = [(1, "REQUIRE SSL"), (2, "REQUIRE X509")];
const SSL_DETAILS: [(&str, &str); 3] = [
    ("ssl_cipher", "REQUIRE CIPHER"),
    ("x509_issuer", "REQUIRE ISSUER"),
    ("x509_subject", "REQUIRE SUBJECT"),
];
const LIMITS: [(&str, &str); 5] = [
    ("max_questions", "MAX_QUERIES_PER_HOUR"),
    ("max_updates", "MAX_UPDATES_PER_HOUR"),
    ("max_connections", "MAX_CONNECTIONS_PER_HOUR"),
    ("max_user_connections", "MAX_USER_CONNECTIONS"),
    ("max_statement_time", "MAX_STATEMENT_TIME"),
];
const SIZE_SECONDS: u32 = 10;

#[derive(Default)]
pub(super) struct Block {
    declared: Vec<String>,
    body: Vec<String>,
}

impl Block {
    pub(super) fn refuse(&mut self, condition: &str, state: &str, message: &str) -> &mut Self {
        self.body.push(format!(
            "IF {condition} THEN SIGNAL SQLSTATE '{state}' SET MESSAGE_TEXT = {}; END IF;",
            literal(message)
        ));
        self
    }

    pub(super) fn then(&mut self, statement: impl Into<String>) -> &mut Self {
        self.body.push(statement.into());
        self
    }

    pub(super) fn declare(&mut self, line: &str) {
        self.declared.push(line.to_owned());
    }

    fn render(&self) -> String {
        let mut text = String::from("BEGIN NOT ATOMIC\n");
        for line in self.declared.iter().chain(&self.body) {
            text.push_str(line);
            text.push('\n');
        }
        text.push_str("END");
        text
    }
}

pub(super) fn together(block: &Block) -> String {
    format!(
        "DELIMITER {DELIMITER}\n{}{DELIMITER}\nDELIMITER ;",
        block.render()
    )
}

pub(super) struct Journal<'a> {
    product: &'a str,
    prefix: Option<&'a str>,
}

impl<'a> Journal<'a> {
    pub(super) fn new(product: &'a str, prefix: Option<&'a str>) -> Self {
        Self { product, prefix }
    }

    pub(super) fn script(&self, block: Option<&Block>, reads: &[String]) -> String {
        let mut script = [
            SESSION,
            NO_AUTO_CREATE_USER,
            CREATE_SCHEMA,
            CREATE_OWNED,
            CREATE_SEEDED,
        ]
        .join("\n");
        script.push_str(&format!("\nDELIMITER {DELIMITER}\n"));
        script.push_str(&self.seed().render());
        script.push_str(DELIMITER);
        script.push('\n');
        if let Some(block) = block {
            script.push_str(&block.render());
            script.push_str(DELIMITER);
            script.push('\n');
        }
        script.push_str("DELIMITER ;\n");
        for read in reads {
            script.push_str(read);
            script.push('\n');
        }
        if !reads.is_empty() {
            script.push_str(&format!("SELECT '{END}' AS `k`;\n"));
        }
        script
    }

    fn seed(&self) -> Block {
        let product = literal(self.product);
        let mut block = Block::default();
        block.declare("DECLARE EXIT HANDLER FOR SQLEXCEPTION BEGIN ROLLBACK; RESIGNAL; END;");
        block.then(format!(
            "IF NOT EXISTS (SELECT 1 FROM {SEEDED} WHERE `product` = {product}) THEN"
        ));
        block.then("START TRANSACTION;");
        if let Some(prefix) = self.prefix {
            let pattern = literal(&format!("{}_%", prefix.replace('_', "\\_")));
            let reserved = reserved_list();
            block.then(format!(
                "INSERT IGNORE INTO {OWNED} (`kind`, `name`, `host`, `product`) SELECT '{DATABASE}', `SCHEMA_NAME`, '', {product} FROM `information_schema`.`SCHEMATA` WHERE BINARY `SCHEMA_NAME` LIKE {pattern} AND BINARY `SCHEMA_NAME` REGEXP {NAME_PATTERN} AND LOWER(`SCHEMA_NAME`) NOT IN {reserved};"
            ));
            block.then(format!(
                "INSERT IGNORE INTO {OWNED} (`kind`, `name`, `host`, `product`) SELECT '{USER}', `User`, `Host`, {product} FROM `mysql`.`global_priv` WHERE `Host` = 'localhost' AND BINARY `User` LIKE {pattern} AND BINARY `User` REGEXP {NAME_PATTERN} AND LOWER(`User`) NOT IN {reserved} AND (CAST(JSON_VALUE(`Priv`, '$.access') AS UNSIGNED) | {GRANT_OPTION}) = {GRANT_OPTION};"
            ));
        }
        block.then(format!(
            "INSERT INTO {SEEDED} (`product`, `prefix`) VALUES ({product}, {});",
            literal(self.prefix.unwrap_or(""))
        ));
        block.then("COMMIT;");
        block.then("END IF;");
        block
    }

    pub(super) fn owned(&self, kind: &str, name: &str, host: &str) -> String {
        format!(
            "EXISTS (SELECT 1 FROM {OWNED} WHERE `kind` = '{kind}' AND `name` = {} AND `host` = {} AND `product` = {})",
            literal(name),
            literal(host),
            literal(self.product)
        )
    }

    pub(super) fn not_owned(&self, kind: &str, name: &str, host: &str) -> String {
        format!("NOT {}", self.owned(kind, name, host))
    }

    pub(super) fn known(kind: &str, name: &str) -> String {
        format!(
            "EXISTS (SELECT 1 FROM {OWNED} WHERE `kind` = '{kind}' AND `name` = {})",
            literal(name)
        )
    }

    pub(super) fn claim(&self, kind: &str, name: &str, host: &str) -> String {
        format!(
            "REPLACE INTO {OWNED} (`kind`, `name`, `host`, `product`) VALUES ('{kind}', {}, {}, {});",
            literal(name),
            literal(host),
            literal(self.product)
        )
    }

    pub(super) fn release(&self, kind: &str, name: &str, hosts: Option<&[String]>) -> String {
        let mut statement = format!(
            "DELETE FROM {OWNED} WHERE `kind` = '{kind}' AND `name` = {}",
            literal(name)
        );
        if let Some(hosts) = hosts {
            statement.push_str(&format!(" AND `host` IN {}", list(hosts)));
        }
        statement.push(';');
        statement
    }

    pub(super) fn database_exists(name: &str) -> String {
        format!(
            "EXISTS (SELECT 1 FROM `information_schema`.`SCHEMATA` WHERE BINARY `SCHEMA_NAME` = BINARY {})",
            literal(name)
        )
    }

    pub(super) fn database_named(name: &str) -> String {
        let name = literal(name);
        std::iter::once(format!(
            "EXISTS (SELECT 1 FROM `mysql`.`db` x WHERE {name} LIKE x.`Db`)"
        ))
        .chain(DATABASE_TABLES.iter().map(|table| {
            format!("EXISTS (SELECT 1 FROM `mysql`.`{table}` x WHERE x.`Db` = {name})")
        }))
        .collect::<Vec<_>>()
        .join(" OR ")
    }

    pub(super) fn login_exists(name: &str) -> String {
        format!(
            "EXISTS (SELECT 1 FROM `mysql`.`global_priv` WHERE `User` = {})",
            literal(name)
        )
    }

    pub(super) fn login_named(name: &str) -> String {
        let name = literal(name);
        ACCOUNT_TABLES[1..]
            .iter()
            .map(|table| {
                format!("EXISTS (SELECT 1 FROM `mysql`.`{table}` x WHERE x.`User` = {name})")
            })
            .collect::<Vec<_>>()
            .join(" OR ")
    }

    pub(super) fn login_absent(name: &str, hosts: &[String]) -> String {
        format!(
            "NOT EXISTS (SELECT 1 FROM `mysql`.`global_priv` WHERE `User` = {} AND `Host` IN {})",
            literal(name),
            list(hosts)
        )
    }

    pub(super) fn foreign_login(&self, name: &str) -> String {
        let product = literal(self.product);
        let name = literal(name);
        ACCOUNT_TABLES
            .iter()
            .map(|table| {
                format!(
                    "EXISTS (SELECT 1 FROM `mysql`.`{table}` x WHERE x.`User` = {name} AND NOT EXISTS (SELECT 1 FROM {OWNED} o WHERE o.`kind` = '{USER}' AND o.`name` = x.`User` AND o.`host` = x.`Host` AND o.`product` = {product}))"
                )
            })
            .collect::<Vec<_>>()
            .join(" OR ")
    }

    pub(super) fn hosts_changed(&self, name: &str, hosts: &[String]) -> String {
        let rows = format!(
            "SELECT COUNT(*) FROM {OWNED} WHERE `kind` = '{USER}' AND `name` = {} AND `product` = {}",
            literal(name),
            literal(self.product)
        );
        format!(
            "({rows}) <> {count} OR ({rows} AND `host` IN {listed}) <> {count}",
            count = hosts.len(),
            listed = list(hosts)
        )
    }

    pub(super) fn login_not_owned(&self, name: &str) -> String {
        format!(
            "NOT EXISTS (SELECT 1 FROM {OWNED} WHERE `kind` = '{USER}' AND `name` = {} AND `product` = {})",
            literal(name),
            literal(self.product)
        )
    }

    pub(super) fn take_rights(&self, scope: &str, login: Option<&str>) -> String {
        let on = identifier(scope);
        let account = "QUOTE(r.`u`), '@', QUOTE(r.`h`)";
        let only = login
            .map(|name| format!(" AND o.`name` = {}", literal(name)))
            .unwrap_or_default();
        format!(
            "FOR r IN (SELECT o.`name` AS `u`, o.`host` AS `h` FROM {OWNED} o WHERE o.`kind` = '{USER}' AND o.`product` = {product}{only}) DO\nIF EXISTS (SELECT 1 FROM `mysql`.`db` x WHERE x.`User` = r.`u` AND x.`Host` = r.`h` AND x.`Db` = {db}) THEN\nEXECUTE IMMEDIATE CONCAT({grant}, {account});\nEXECUTE IMMEDIATE CONCAT({option}, {account});\nEXECUTE IMMEDIATE CONCAT({all}, {account});\nEND IF;\nEND FOR;",
            product = literal(self.product),
            db = literal(scope),
            grant = literal(&format!("GRANT SELECT ON {on}.* TO ")),
            option = literal(&format!("REVOKE GRANT OPTION ON {on}.* FROM ")),
            all = literal(&format!("REVOKE ALL PRIVILEGES ON {on}.* FROM ")),
        )
    }

    pub(super) fn copy_credentials(block: &mut Block, name: &str, from: &[String]) {
        for line in [
            "DECLARE v_plugin TEXT DEFAULT NULL;",
            "DECLARE v_auth TEXT DEFAULT NULL;",
            "DECLARE v_locked TEXT DEFAULT NULL;",
            "DECLARE v_or INT DEFAULT 0;",
            "DECLARE v_priv LONGTEXT DEFAULT NULL;",
        ] {
            block.declare(line);
        }
        block.then(format!(
            "SELECT JSON_VALUE(`Priv`, '$.plugin'), JSON_VALUE(`Priv`, '$.authentication_string'), JSON_VALUE(`Priv`, '$.account_locked'), JSON_EXISTS(`Priv`, '$.auth_or'), `Priv` INTO v_plugin, v_auth, v_locked, v_or, v_priv FROM `mysql`.`global_priv` WHERE `User` = {} AND `Host` IN {} ORDER BY `Host` LIMIT 1;",
            literal(name),
            list(from)
        ));
        block.refuse(
            "v_plugin IS NULL OR v_auth IS NULL",
            NOT_OURS,
            &format!("no account of the login {name} exists to take its password from"),
        );
        block.refuse(
            &format!("v_or <> 0 OR v_plugin NOT IN {COPIED_PLUGINS}"),
            NOT_OURS,
            &format!(
                "the login {name} signs in by a method the agent does not copy to a new address"
            ),
        );
        let ssl_type = "IFNULL(JSON_VALUE(v_priv, '$.ssl_type'), 0)";
        let mut kept = SSL_TYPES
            .iter()
            .map(|(value, setting)| (format!("{ssl_type} = {value}"), *setting))
            .collect::<Vec<_>>();
        kept.extend(SSL_DETAILS.iter().map(|(key, setting)| {
            (
                format!("IFNULL(JSON_VALUE(v_priv, '$.{key}'), '') <> ''"),
                *setting,
            )
        }));
        kept.push((format!("{ssl_type} <> 0"), "REQUIRE"));
        kept.extend(LIMITS.iter().map(|(key, setting)| {
            (
                format!("IFNULL(JSON_VALUE(v_priv, '$.{key}'), 0) <> 0"),
                *setting,
            )
        }));
        for (condition, setting) in kept {
            block.refuse(
                &condition,
                NOT_OURS,
                &format!(
                    "the login {name} has {setting}, which the agent does not copy to a new address"
                ),
            );
        }
    }

    pub(super) fn create_copy(name: &str, host: &str) -> String {
        format!(
            "EXECUTE IMMEDIATE CONCAT('CREATE USER ', QUOTE({}), '@', QUOTE({}), ' IDENTIFIED VIA ', v_plugin, ' USING ', QUOTE(v_auth), IF(IFNULL(v_locked, '') IN ('1', 'true'), ' ACCOUNT LOCK', ''));",
            literal(name),
            literal(host)
        )
    }

    pub(super) fn hosts_read(&self, name: &str) -> String {
        format!(
            "SELECT '{ROW}' AS `k`, HEX(`host`) AS `h` FROM {OWNED} WHERE `kind` = '{USER}' AND `name` = {} AND `product` = {} ORDER BY `host`;",
            literal(name),
            literal(self.product)
        )
    }

    pub(super) fn databases_read(&self) -> String {
        let product = literal(self.product);
        let reserved = reserved_list();
        format!(
            "SET STATEMENT max_statement_time = {SIZE_SECONDS} FOR SELECT '{ROW}' AS `k`, IF(o.`name` IS NULL, 'unassigned', '{DATABASE}') AS `t`, HEX(s.`SCHEMA_NAME`) AS `n`, COALESCE(SUM(t.`DATA_LENGTH` + t.`INDEX_LENGTH`), 0) AS `b` FROM `information_schema`.`SCHEMATA` s LEFT JOIN {OWNED} o ON o.`kind` = '{DATABASE}' AND BINARY o.`name` = BINARY s.`SCHEMA_NAME` LEFT JOIN `information_schema`.`TABLES` t ON BINARY t.`TABLE_SCHEMA` = BINARY s.`SCHEMA_NAME` WHERE (o.`name` IS NULL OR o.`product` = {product}) AND LOWER(s.`SCHEMA_NAME`) NOT IN {reserved} GROUP BY s.`SCHEMA_NAME`, o.`name` UNION ALL SELECT '{ROW}', 'missing', HEX(o.`name`), 0 FROM {OWNED} o WHERE o.`kind` = '{DATABASE}' AND o.`product` = {product} AND NOT EXISTS (SELECT 1 FROM `information_schema`.`SCHEMATA` s WHERE BINARY s.`SCHEMA_NAME` = BINARY o.`name`) ORDER BY 2, 3;"
        )
    }

    pub(super) fn users_read(&self) -> String {
        format!(
            "SELECT '{ROW}' AS `k`, HEX(o.`name`) AS `n`, HEX(o.`host`) AS `h`, EXISTS (SELECT 1 FROM `mysql`.`global_priv` g WHERE g.`User` = o.`name` AND g.`Host` = o.`host`) AS `p` FROM {OWNED} o WHERE o.`kind` = '{USER}' AND o.`product` = {} ORDER BY o.`name`, o.`host`;",
            literal(self.product)
        )
    }

    pub(super) fn secrets_read(&self, host: Option<&str>) -> String {
        let at = host
            .map(|host| format!(" AND o.`host` = {}", literal(host)))
            .unwrap_or_default();
        format!(
            "SELECT '{ROW}' AS `k`, HEX(o.`name`) AS `n`, HEX(IFNULL(JSON_VALUE(g.`Priv`, '$.plugin'), '')) AS `m`, HEX(IFNULL(JSON_VALUE(g.`Priv`, '$.authentication_string'), '')) AS `s`, JSON_EXISTS(g.`Priv`, '$.auth_or') AS `o` FROM {OWNED} o JOIN `mysql`.`global_priv` g ON g.`User` = o.`name` AND g.`Host` = o.`host` WHERE o.`kind` = '{USER}' AND o.`product` = {}{at} ORDER BY o.`name`, o.`host`;",
            literal(self.product)
        )
    }
}

pub(super) fn account(name: &str, host: &str) -> String {
    format!("{}@{}", literal(name), literal(host))
}

pub(super) fn list(values: &[String]) -> String {
    format!(
        "({})",
        values
            .iter()
            .map(|value| literal(value))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

fn reserved_list() -> String {
    format!(
        "({})",
        RESERVED
            .iter()
            .map(|name| literal(&name.to_ascii_lowercase()))
            .collect::<Vec<_>>()
            .join(", ")
    )
}
