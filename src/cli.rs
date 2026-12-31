//! Local tooling that uses the same compiler as serve, without starting jobs.
use crate::{
    NativeRegistry, Result, ViewRequest, build, load_config, local, read_page, resolve_db,
};
use axum::{
    body::to_bytes,
    http::{StatusCode, header},
};
use rusqlite::{Connection, OpenFlags, backup::Backup};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
    time::Duration,
};

fn sqlite_path(root: &Path, config: &Value) -> Result<Option<PathBuf>> {
    let url = resolve_db(&config["db"])?;
    match url.as_deref() {
        None | Some("sqlite::memory:") => Ok(None),
        Some(url) => Ok(Some(local(
            root,
            url.strip_prefix("sqlite://")
                .ok_or("this CLI operation is available for SQLite apps only")?,
        )?)),
    }
}

fn db_copy(path: Option<&Path>) -> Result<Connection> {
    let mut db = Connection::open_in_memory()?;
    if let Some(path) = path.filter(|p| p.exists()) {
        let source = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let snapshot = Backup::new(&source, &mut db)?;
        snapshot.run_to_completion(512, Duration::from_millis(10), None)?;
    }
    Ok(db)
}

fn schema(db: &Connection) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let mut tables = db.prepare("SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")?;
    let tables = tables
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = BTreeMap::new();
    for table in tables {
        let mut statement = db.prepare("SELECT name, type FROM pragma_table_info(?1)")?;
        let fields = statement
            .query_map([&table], |r| {
                Ok(format!(
                    "{} {}",
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?
                ))
            })?
            .collect::<rusqlite::Result<BTreeSet<_>>>()?;
        out.insert(table, fields);
    }
    Ok(out)
}

type DeclarationModel<'a> = (
    BTreeMap<String, Option<String>>,
    crate::crud::Catalog,
    Option<&'a str>,
);
fn declarations<'a>(root: &Path, config: &'a Value) -> Result<DeclarationModel<'a>> {
    let mut paths = Vec::new();
    crate::page_files(root, &mut paths)?;
    let comments = regex::Regex::new(r"(?s)<!--.*?-->")?;
    let mut tables = BTreeMap::new();
    let mut catalog = crate::crud::Catalog::default();
    for path in paths
        .into_iter()
        .filter(|p| p.extension().is_some_and(|ext| ext == "html"))
    {
        let raw = crate::text_file(&path)?;
        let source = comments.replace_all(&raw, "");
        let (_, declared) = crate::table_declarations::read(&source)?;
        catalog.register_forms(&source)?;
        let owner_scoped = declared.guard.is_some()
            || source.contains(":session.id")
            || source.contains("{session");
        for (name, seed) in declared.tables {
            catalog.register(&name, &source)?;
            if owner_scoped
                && config["auth"].is_object()
                && !name.eq_ignore_ascii_case(config["auth"]["table"].as_str().unwrap_or("users"))
            {
                catalog.infer_owner_scope(&name);
            }
            crate::table_declarations::merge(&mut tables, &name, seed)?;
        }
        let auth = config["auth"]
            .as_object()
            .map(|_| config["auth"]["table"].as_str().unwrap_or("users"));
        catalog.register_relations(&source, &mut tables, auth)?;
    }
    if let Some(configured) = config["seed"].as_object() {
        for (name, seed) in configured {
            crate::table_declarations::merge(
                &mut tables,
                name,
                Some(seed.as_str().ok_or("seed pathname must be text")?.into()),
            )?;
        }
    }
    let authentication = if config["auth"].is_object() {
        Some(config["auth"]["table"].as_str().unwrap_or("users"))
    } else {
        None
    };
    if let Some(name) = authentication {
        tables.retain(|table, _| !table.eq_ignore_ascii_case(name));
    }
    Ok((tables, catalog, authentication))
}
fn affinity(ty: &str) -> &'static str {
    let ty = ty.to_ascii_uppercase();
    if ty.contains("INT") || ty.contains("BOOL") {
        "INTEGER"
    } else if ["REAL", "DOUBLE", "FLOAT", "NUMERIC", "DECIMAL"]
        .iter()
        .any(|v| ty.contains(v))
    {
        "REAL"
    } else {
        "TEXT"
    }
}
fn columns(fields: &BTreeSet<String>) -> BTreeMap<String, String> {
    fields
        .iter()
        .filter_map(|f| {
            f.split_once(' ')
                .map(|(k, t)| (k.to_string(), t.to_string()))
        })
        .collect()
}
fn preserve(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "id" | "user_id"
            | "created_at"
            | "updated_at"
            | "password"
            | "password_hash"
            | "role"
            | "is_admin"
    )
}
fn quoted(name: &str) -> Result<String> {
    if !crate::identifier(name) {
        return Err("invalid schema identifier".into());
    }
    Ok(format!("\"{name}\""))
}
#[derive(Default)]
struct Drift {
    retype: Vec<(String, String, String)>,
    extra: Vec<(String, String)>,
}
fn drift(
    table: &str,
    current: &BTreeMap<String, String>,
    want: &BTreeMap<String, String>,
    result: &mut Drift,
) {
    for (name, ty) in current {
        if preserve(name) {
            continue;
        }
        if let Some(expected) = want.get(name) {
            if affinity(ty) != affinity(expected) {
                println!("~ {table}.{name}: {ty} -> {expected} (kept without --force)");
                result
                    .retype
                    .push((table.into(), name.clone(), affinity(expected).into()));
            }
        } else {
            println!("- {table}.{name} (kept without --force)");
            result.extra.push((table.into(), name.clone()));
        }
    }
}
fn postgres_schema_plan(
    root: &Path,
    config: &Value,
    url: &str,
    apply: bool,
    force: bool,
) -> Result<()> {
    let pg = crate::postgres_db::Pg::new(url, 1)?;
    let (tables, catalog, authentication) = declarations(root, config)?;
    let mut model = Connection::open_in_memory()?;
    crate::table_declarations::infer(root, &mut model, &tables)?;
    catalog.ensure_schema(&mut model)?;
    let proposed = schema(&model)?;
    let mut changes = Vec::new();
    let mut destructive = Drift::default();
    {
        let mut client = pg.connect()?;
        let mut tx = client.build_transaction().read_only(true).start()?;
        for table in tables.keys() {
            let current=tx.query("SELECT column_name,data_type FROM information_schema.columns WHERE table_schema=current_schema() AND table_name=$1",&[table])?
                .iter().map(|row|(row.get(0),row.get(1))).collect::<BTreeMap<String,String>>();
            let Some(expected) = proposed.get(table) else {
                continue;
            };
            if current.is_empty() {
                changes.push(format!("+ table {table}"));
            } else {
                for spec in expected {
                    let column = spec
                        .split_once(' ')
                        .map_or(spec.as_str(), |(column, _)| column);
                    if !current.contains_key(column) {
                        changes.push(format!("+ {table}.{spec}"));
                    }
                }
                if crate::schema_files(&root)?.is_empty() {
                    drift(table, &current, &columns(expected), &mut destructive);
                }
            }
        }
        tx.commit()?;
    }
    if apply {
        if force && !crate::schema_files(&root)?.is_empty() {
            return Err(
                "--force refuses apps with authored schema SQL; use an explicit database migration"
                    .into(),
            );
        }
        catalog.setup_postgres(&pg, root, &tables, authentication)?;
        if force {
            let mut c = pg.connect()?;
            let mut tx = c.transaction()?;
            for (table, col, ty) in destructive.retype {
                let ty = match ty.as_str() {
                    "INTEGER" => "BIGINT",
                    "REAL" => "DOUBLE PRECISION",
                    _ => "TEXT",
                };
                let (t, c) = (quoted(&table)?, quoted(&col)?);
                tx.batch_execute(&format!(
                    "ALTER TABLE {t} ALTER COLUMN {c} TYPE {ty} USING {c}::{ty}"
                ))?;
            }
            for (table, col) in destructive.extra {
                tx.batch_execute(&format!(
                    "ALTER TABLE {} DROP COLUMN {}",
                    quoted(&table)?,
                    quoted(&col)?
                ))?;
            }
            tx.commit()?;
        }
    }
    if changes.is_empty() {
        println!("No additive PostgreSQL table declaration changes.");
    } else {
        for alteration in changes {
            println!("{alteration}");
        }
    }
    if !apply {
        println!("Preview only. The PostgreSQL database was not modified.");
    }
    if !crate::schema_files(&root)?.is_empty() {
        println!(
            "schema.sql and schema/ are authored SQL and is handled separately at server startup."
        );
    }
    Ok(())
}

fn sqlite_force(db: &mut Connection, drift: &Drift) -> Result<()> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut rebuild = BTreeSet::new();
    for (table, _, _) in &drift.retype {
        rebuild.insert(table.clone());
    }
    for table in &rebuild {
        let t = quoted(table)?;
        let raw: String = tx.query_row(
            "SELECT sql FROM sqlite_schema WHERE type='table' AND name=?1",
            [table],
            |r| r.get(0),
        )?;
        let upper = raw.to_ascii_uppercase();
        if [
            "CHECK",
            " UNIQUE",
            "REFERENCES",
            "GENERATED",
            "STRICT",
            "WITHOUT ROWID",
            "AUTOINCREMENT",
            "COLLATE",
        ]
        .iter()
        .any(|word| upper.contains(word))
        {
            return Err(format!(
                "cannot safely retype constrained table {table}; use an explicit migration"
            )
            .into());
        }
        let objects: i64 = tx.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE tbl_name=?1 AND type IN ('index','trigger')",
            [table],
            |r| r.get(0),
        )?;
        if objects != 0 {
            return Err(format!("cannot safely retype indexed/triggered table {table}").into());
        }
        for other in schema(&tx)?.keys() {
            let mut stmt = tx.prepare(r#"SELECT "table" FROM pragma_foreign_key_list(?1)"#)?;
            let refs = stmt
                .query_map([other], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if (other == table && !refs.is_empty()) || refs.contains(table) {
                return Err(format!("cannot safely retype referenced table {table}").into());
            }
        }
        let current = {
            let mut stmt = tx.prepare(
                r#"SELECT name,type,"notnull",dflt_value,pk,hidden FROM pragma_table_xinfo(?1)"#,
            )?;
            stmt.query_map([table], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut defs = Vec::new();
        let mut targets = Vec::new();
        let mut sources = Vec::new();
        for (col, ty, notnull, default, pk, hidden) in current {
            if hidden != 0
                || (pk != 0 && col != "id")
                || (notnull != 0 && col != "id")
                || (default.is_some() && col != "created_at")
            {
                return Err(
                    format!("cannot safely retype non-inferred column {table}.{col}").into(),
                );
            }
            if drift.extra.iter().any(|(t, c)| t == table && c == &col) {
                continue;
            }
            let c = quoted(&col)?;
            let target = drift
                .retype
                .iter()
                .find(|(t, c, _)| t == table && c == &col)
                .map(|(_, _, ty)| ty.as_str());
            let typ = target.unwrap_or_else(|| affinity(&ty));
            defs.push(if col == "id" {
                "id INTEGER PRIMARY KEY".into()
            } else if col == "created_at" {
                "created_at TEXT DEFAULT CURRENT_TIMESTAMP".into()
            } else {
                format!("{c} {typ}")
            });
            targets.push(c.clone());
            if let Some(ty) = target {
                // Refuse lossy text-to-number casts: SQLite otherwise turns
                // arbitrary strings into zero without warning.
                let invalid:bool=tx.query_row(&format!("SELECT EXISTS(SELECT 1 FROM {t} WHERE {c} IS NOT NULL AND ((typeof({c})='text' AND trim({c})<>CAST(CAST({c} AS {ty}) AS TEXT)) OR (typeof({c}) IN ('integer','real') AND CAST({c} AS {ty})<>{c})))"),[],|r|r.get(0))?;
                if ty != "TEXT" && invalid {
                    return Err(format!("lossy conversion refused for {table}.{col}").into());
                }
                sources.push(format!("CAST({c} AS {ty})"));
            } else {
                sources.push(c);
            }
        }
        let temp = quoted(&format!("__spark_rebuild_{table}"))?;
        tx.execute(&format!("CREATE TABLE {temp} ({})", defs.join(",")), [])?;
        tx.execute(
            &format!(
                "INSERT INTO {temp} ({}) SELECT {} FROM {t}",
                targets.join(","),
                sources.join(",")
            ),
            [],
        )?;
        tx.execute(&format!("DROP TABLE {t}"), [])?;
        tx.execute(&format!("ALTER TABLE {temp} RENAME TO {t}"), [])?;
    }
    for (table, col) in &drift.extra {
        if !rebuild.contains(table) {
            tx.execute(
                &format!(
                    "ALTER TABLE {} DROP COLUMN {}",
                    quoted(table)?,
                    quoted(col)?
                ),
                [],
            )?;
        }
    }
    tx.commit()?;
    Ok(())
}

pub fn schema_plan(root: PathBuf, apply: bool) -> Result<()> {
    schema_plan_force(root, apply, false)
}
pub fn schema_plan_force(root: PathBuf, apply: bool, force: bool) -> Result<()> {
    schema_plan_native(root, apply, force, &NativeRegistry::default())
}

pub(crate) fn schema_plan_native(
    root: PathBuf,
    apply: bool,
    force: bool,
    native: &NativeRegistry,
) -> Result<()> {
    let root = root.canonicalize()?;
    let config = load_config(&root)?;
    if force && !apply {
        return Err("--force is only for db push".into());
    }
    if let Some(url) = resolve_db(&config["db"])?
        .filter(|url| url.starts_with("postgres://") || url.starts_with("postgresql://"))
    {
        return postgres_schema_plan(&root, &config, &url, apply, force);
    }
    let file = sqlite_path(&root, &config)?;
    // Always compile on a copy first; a broken page or bad seed must not
    // partially apply its inferred schema to the original database.
    let db = db_copy(file.as_deref())?;
    db.busy_timeout(Duration::from_secs(2))?;
    let before = schema(&db)?;
    let preview = build(&root, db, &config, native, None)?;
    let after = schema(&*preview.db.lock().map_err(|_| "schema plan lock poisoned")?)?;
    let (tables, catalog, _) = declarations(&root, &config)?;
    let mut model = Connection::open_in_memory()?;
    crate::table_declarations::infer(&root, &mut model, &tables)?;
    catalog.ensure_schema(&mut model)?;
    let inferred = schema(&model)?;
    let authored = !crate::schema_files(&root)?.is_empty();
    let mut destructive = Drift::default();
    if !authored {
        for (table, want) in &inferred {
            if tables.contains_key(table)
                && let Some(current) = before.get(table)
            {
                drift(table, &columns(current), &columns(want), &mut destructive);
            }
        }
    }
    let mut found = false;
    for (table, fields) in after {
        if let Some(previous) = before.get(&table) {
            for column in fields.difference(previous) {
                println!("+ {table}.{column}");
                found = true;
            }
        } else {
            println!(
                "+ table {table} ({})",
                fields.into_iter().collect::<Vec<_>>().join(", ")
            );
            found = true;
        }
    }
    if !found {
        println!("No additive SQLite schema changes.");
    }
    if !apply {
        println!("Preview only; the source database was not modified.");
        return Ok(());
    }
    if force && authored {
        return Err("--force refuses authored schema SQL; use an explicit migration".into());
    }
    let Some(path) = file else { return Ok(()) };
    if force {
        sqlite_force(
            &mut *preview.db.lock().map_err(|_| "schema plan lock poisoned")?,
            &destructive,
        )?;
    }
    let db = Connection::open(&path)?;
    db.busy_timeout(Duration::from_secs(2))?;
    let actual = build(&root, db, &config, native, None)?;
    if force {
        sqlite_force(
            &mut *actual.db.lock().map_err(|_| "schema plan lock poisoned")?,
            &destructive,
        )?;
    }
    Ok(())
}

fn safe_output(root: &Path, route: &str) -> Result<PathBuf> {
    let path = route.trim_start_matches('/');
    let p = Path::new(path);
    if p.components().any(|c| !matches!(c, Component::Normal(_)))
        || path.split('/').any(|x| x.starts_with('.'))
    {
        return Err("invalid static output path".into());
    }
    Ok(root.join(p))
}

pub fn static_build(root: PathBuf) -> Result<()> {
    static_build_native(root, &NativeRegistry::default())
}

pub(crate) fn static_build_native(root: PathBuf, native: &NativeRegistry) -> Result<()> {
    let root = root.canonicalize()?;
    let mut config = load_config(&root)?;
    for key in ["auth", "uploads", "middleware", "mail"] {
        if !config[key].is_null() && config[key] != Value::Bool(false) {
            return Err(format!("static export refuses apps with {key} enabled").into());
        }
    }
    config["livePanels"] = Value::Bool(false);
    config["__static"] = Value::Bool(true);
    let db = db_copy(sqlite_path(&root, &config)?.as_deref())?;
    let app = build(&root, db, &config, native, None)?;
    let destination = root.join("dist-html");
    if destination.symlink_metadata().is_ok() {
        return Err("dist-html already exists; static build never overwrites it".into());
    }
    let mut suffix = [0_u8; 8];
    getrandom::getrandom(&mut suffix)?;
    let staging = root.join(format!(".spark-export-{:x}", u64::from_le_bytes(suffix)));
    fs::create_dir(&staging)?;
    let output = (|| -> Result<()> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let mut public = BTreeSet::new();
        for (key, (_, bytes)) in &app.assets {
            let path = safe_output(&staging, key)?;
            fs::create_dir_all(path.parent().ok_or("no asset parent")?)?;
            fs::write(&path, bytes)?;
            public.insert(path);
        }
        let mut pages = 0;
        for route in app.pages.keys() {
            if route.contains(['[', ']']) {
                eprintln!("Skipped dynamic route {route}; static export needs a concrete path.");
                continue;
            }
            let response = read_page(
                &app,
                ViewRequest {
                    path: route,
                    query: Default::default(),
                    raw_query: "",
                    headers: Default::default(),
                    user: None,
                    baseline: None,
                    cookie: None,
                    form: None,
                    data_only: false,
                },
            )?;
            if response.status() != StatusCode::OK
                || !response
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|t| t.starts_with("text/html"))
            {
                continue;
            }
            let output = safe_output(&staging, route)?.join("index.html");
            if public.contains(&output) {
                return Err("page and public asset target the same file".into());
            }
            fs::create_dir_all(output.parent().ok_or("no output parent")?)?;
            let bytes = rt.block_on(to_bytes(response.into_body(), 2 * 1024 * 1024))?;
            fs::write(output, bytes)?;
            pages += 1;
        }
        if destination.symlink_metadata().is_ok() {
            return Err("dist-html appeared during build".into());
        }
        fs::rename(&staging, &destination)?;
        println!("Exported {pages} HTML pages to {}", destination.display());
        Ok(())
    })();
    if output.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    output
}

/// Restart an isolated development child when app source changes. Data files,
/// build output and vendor directories are intentionally excluded.
pub async fn dev(root: PathBuf) -> Result<()> {
    fn fingerprint(root: &Path) -> Result<BTreeMap<PathBuf, (Option<std::time::SystemTime>, u64)>> {
        let mut paths = vec![root.join("spark.json"), root.join("schema.sql")];
        crate::page_files(root, &mut paths)?;
        paths.retain(|p| {
            matches!(
                p.extension().and_then(|s| s.to_str()),
                Some("json" | "html" | "css" | "sql" | "md" | "png" | "jpg" | "webp" | "woff2")
            )
        });
        for folder in [
            "pages",
            "components",
            "api",
            "content",
            "seed",
            "jobs",
            "queries",
            "schema",
            "public",
            "modules",
        ] {
            crate::files(&root.join(folder), &mut paths)?;
        }
        Ok(paths
            .into_iter()
            .filter_map(|path| {
                let info = path.symlink_metadata().ok()?;
                info.file_type()
                    .is_file()
                    .then(|| (path, (info.modified().ok(), info.len())))
            })
            .collect())
    }
    let root = root.canonicalize()?;
    let executable = std::env::current_exe()?;
    let launch = || {
        std::process::Command::new(&executable)
            .arg("start")
            .arg(&root)
            .env("SPARK_DEV_MODE", "1")
            .spawn()
    };
    let mut known = fingerprint(&root)?;
    let mut child = launch()?;
    let mut tick = tokio::time::interval(Duration::from_millis(400));
    let shutdown = tokio::signal::ctrl_c();
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            signal = &mut shutdown => {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(signal?);
            }
            _ = tick.tick() => {
                let current = match fingerprint(&root) {
                    Ok(value) => value,
                    Err(err) => { eprintln!("Could not inspect Spark app changes: {err}"); continue; }
                };
                if current == known { continue; }
                known = current;
                if child.try_wait()?.is_none() {
                    let _ = child.kill();
                    child.wait()?;
                }
                child = launch()?;
            }
        }
    }
}
